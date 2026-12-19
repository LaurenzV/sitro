# sitro

A Rust library and command-line tool for rendering PDFs with multiple backends to compare output across different PDF engines.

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
| hayro | - | native (`hayro` feature) |

All backends render the CropBox, except Serenity, which renders the MediaBox. MuPDF and Serenity can't hide annotations, and Serenity can't open AES-256 encrypted documents.

## Setup

Quartz and hayro need no setup. The other backends need Docker to be installed and running: sitro uses the Docker image pinned to the crate by its multi-platform manifest digest and pulls it when it isn't available locally. The container starts with the first render that needs it and starts again if it stops. It runs as an unprivileged user without network access or capabilities. Windows isn't supported.

## Library

```rust
use sitro::{Backend, Pages, RENDER_INSTANCE, RenderOptions};

let pdf = std::fs::read("file.pdf").unwrap();
let options = RenderOptions::default().with_scale(2.0).with_pages(Pages::only([1]));
let pages = RENDER_INSTANCE.render(Backend::Pdfium, &pdf, &options).unwrap();
std::fs::write("page-1.png", &pages[0]).unwrap();
```

`RenderOptions` also takes a password, whether to render annotations, and a timeout (two minutes by default). `render_partial` keeps the pages that could be rendered and reports why each of the others failed.

These environment variables configure the renderer (see `RendererBuilder`):

| Variable | Effect |
|---|---|
| `SITRO_DOCKER_IMAGE` | Use another image, e.g. a local build |
| `SITRO_DOCKER` | Path of the `docker` executable |
| `SITRO_DOCKER_PLATFORM` | Image platform to run, e.g. `linux/amd64` |
| `SITRO_NO_PULL` | Fail instead of pulling a missing image |
| `SITRO_MAX_JOBS` | How many Docker renders run at the same time |
| `SITRO_JOB_MEMORY_MB` | Memory limit of one Docker render (default 4096) |
| `SITRO_CONTAINER_MEMORY_MB` | Memory limit of the whole container (default none) |

## Command line

```bash
cargo install --git https://github.com/LaurenzV/sitro --features cli
sitro file.pdf
```

`sitro` renders the PDF with every available backend and writes one labeled grid per page. `sitro --help` lists the options, e.g. `-p 2-4` for pages, `-b pdfium,mupdf` for backends, and `--hayro DIR` to add a hayro checkout.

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
