/*!
Render PDFs with multiple backends to compare output across different PDF engines.

# Backends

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

# Setup

The Quartz and Hayro backends run natively with no additional setup. The others need Docker to be installed and running: sitro uses the Docker image pinned to this crate version by its multi-platform manifest digest and pulls it when it is not available locally. It starts the container with the first render that needs it, and starts it again if it stops.

[`RendererBuilder`] lists the environment variables that configure the renderer, e.g. `SITRO_DOCKER_IMAGE` to use another image.

# Example

```no_run
use sitro::{Backend, Pages, RENDER_INSTANCE, RenderOptions};

let pdf = std::fs::read("file.pdf").unwrap();
let options = RenderOptions::default().with_scale(2.0).with_pages(Pages::only([1]));
let pages = RENDER_INSTANCE.render(Backend::Pdfium, &pdf, &options).unwrap();
std::fs::write("page-1.png", &pages[0]).unwrap();
```
*/

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod backend;
mod error;
mod options;
#[allow(dead_code)]
mod protocol;
mod renderer;

pub use backend::{Backend, UnknownBackend};
pub use error::RenderError;
pub use options::{Pages, RenderOptions};
pub use renderer::{
    PartialRender, RENDER_INSTANCE, RenderedDocument, RenderedPage, Renderer, RendererBuilder,
};
