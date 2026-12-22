#!/bin/bash
set -euo pipefail

IMAGE="vallaris/sitro-backends"
ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
LOCK_FILE="$ROOT_DIR/docker/backend-image.lock"
cd "$ROOT_DIR"

usage() {
    echo "Usage: $0 build [tag]   build a local image for testing (default tag: sitro-local:dev)" >&2
    echo "       $0 sync-lock     pin the published image of the current crate version" >&2
    exit 1
}

crate_version() {
    local package_id version
    package_id="$(cargo pkgid --package sitro)"
    version="${package_id##*#}"
    version="${version##*@}"
    if [[ "$version" == *+* ]]; then
        echo "Cargo versions containing build metadata (+) cannot be used as Docker tags: $version" >&2
        exit 1
    fi
    printf '%s\n' "$version"
}

case "${1:-}" in
    build)
        [[ "$#" -le 2 ]] || usage
        tag="${2:-sitro-local:dev}"
        jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)"
        docker buildx build --build-arg BUILD_JOBS="$jobs" -f docker/Dockerfile -t "$tag" --load .
        echo "Built $tag. Test with: SITRO_DOCKER_IMAGE=$tag cargo test"
        ;;
    sync-lock)
        [[ "$#" -eq 1 ]] || usage
        version="$(crate_version)"
        digest="$(
            docker buildx imagetools inspect "$IMAGE:$version" |
                awk '$1 == "Digest:" { print $2; exit }'
        )"
        if [[ ! "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
            echo "Invalid image digest: $digest" >&2
            exit 1
        fi
        lock_file_tmp="$(mktemp "$LOCK_FILE.XXXXXX")"
        printf '%s:%s@%s\n' "$IMAGE" "$version" "$digest" > "$lock_file_tmp"
        mv "$lock_file_tmp" "$LOCK_FILE"
        echo "Pinned $IMAGE:$version to $digest in docker/backend-image.lock"
        ;;
    *)
        usage
        ;;
esac
