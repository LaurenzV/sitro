#!/bin/bash
set -euo pipefail

for tag in "$@"; do
    status="$(curl -sS -o /dev/null -w '%{http_code}' "$TAGS_API/$tag")"
    case "$status" in
        404) ;;
        200)
            echo "$IMAGE:$tag already exists" >&2
            exit 1
            ;;
        *)
            echo "Couldn't check whether $IMAGE:$tag exists (HTTP $status)" >&2
            exit 1
            ;;
    esac
done
