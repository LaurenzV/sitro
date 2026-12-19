# sitro

A Rust library for rendering PDFs with multiple backends to compare output across different PDF engines.

## Backends

| Backend | Used by | Platform |
|---------|---------|----------|
| pdfium | Google Chrome | Docker |
| mupdf | - | Docker |
| poppler | Evince, GNOME | Docker |
| ghostscript | - | Docker |
| pdfbox | Apache | Docker |
| pdf.js | Firefox | Docker |
| serenity | SerenityOS | Docker |
| quartz | Apple Preview | macOS native |
| hayro | - | native |

## Setup

Docker must be installed and running. Sitro automatically uses the Docker image pinned to the crate by its multi-platform manifest digest and pulls it when it is not available locally.

That's it. When accessing the global render instance, sitro will automatically spawn a Docker container that contains the utilities necessary for rendering the PDFs with the given backend.

Set `SITRO_DOCKER_IMAGE` to override the image, for example when testing a local build.

## Testing a local image

```bash
./docker/image.sh build
SITRO_DOCKER_IMAGE=sitro-local:dev cargo test
```

## Publishing the Docker image

Releases are built by the manual `Release Docker image` workflow:

1. Update `version` in `Cargo.toml` and merge it into `main`.
2. Start the workflow on `main` under Actions. It builds the image natively on amd64 and arm64 and runs the tests against each, without access to any credentials. After you approve the `release` environment, it pushes exactly the tested images as `<version>-amd64` and `<version>-arm64` and combines them into the `<version>` tag. It refuses to run if `<version>` exists; the architecture tags of a release that failed halfway are overwritten by a rerun.
3. Pin the published image and commit the lock file:

   ```bash
   ./docker/image.sh sync-lock
   ```

Dependencies that link to that commit then use the pinned image. Version tags must not contain SemVer build metadata (`+...`) because `+` is not valid in a Docker tag.

The workflow needs a `release` environment that requires a reviewer and only allows deployments from `main`, holding a Docker Hub access token (read and write, no delete) as `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN`. Making the `<version>` tags immutable on Docker Hub, with a rule such as `^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$` that leaves the architecture tags mutable, guards against overwrites as well.

## Note

Note that this crate has been built for personal purposes and has not been reviewed carefully (including for example the code for rendering via the Quartz framework). I don't recommend using this crate for production use cases.
