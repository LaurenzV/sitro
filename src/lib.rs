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

Docker must be installed and running. Sitro automatically uses the Docker image pinned to this crate version by its multi-platform manifest digest and pulls it when it is not available locally.

Set `SITRO_DOCKER_IMAGE` to override the image. The Quartz and Hayro backends run natively with no additional setup.
*/

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(dead_code)]

#[allow(dead_code)]
mod protocol;
mod renderer;
pub use renderer::*;
