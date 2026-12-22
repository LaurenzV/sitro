use crate::protocol::{RenderRequest, Request, Response};
#[cfg(feature = "hayro")]
use hayro::RenderCache;
#[cfg(feature = "hayro")]
use hayro::RenderSettings;
#[cfg(feature = "hayro")]
use hayro::hayro_interpret::InterpreterSettings;
#[cfg(feature = "hayro")]
use hayro::hayro_syntax::Pdf;
#[cfg(feature = "hayro")]
use hayro::vello_cpu::color::AlphaColor;
use std::cmp::min;
use std::env;
#[cfg(feature = "hayro")]
use std::sync::Arc;
use std::sync::LazyLock;
use tiny_skia::{Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

mod docker;
#[cfg(target_os = "macos")]
mod quartz;

const DOCKER_IMAGE: &str = include_str!("../../docker/backend-image.lock");

/// The global render instance.
pub static RENDER_INSTANCE: LazyLock<Result<Renderer, String>> = LazyLock::new(|| Renderer::new());

/// The renderer used to render PDFs with different backends.
pub struct Renderer {
    docker: docker::Docker,
}

impl Renderer {
    fn new() -> Result<Self, String> {
        let docker_image =
            env::var("SITRO_DOCKER_IMAGE").unwrap_or_else(|_| DOCKER_IMAGE.trim().to_string());
        let max_jobs = std::thread::available_parallelism().map_or(2, |n| n.get());
        Ok(Self {
            docker: docker::Docker::new(docker_image, max_jobs),
        })
    }

    /// Render a PDF using the specified backend.
    pub fn render(
        &self,
        backend: &Backend,
        buf: &[u8],
        options: &RenderOptions,
    ) -> Result<RenderedDocument, String> {
        // For native backends, handle directly without Docker
        match backend {
            Backend::Quartz => {
                #[cfg(target_os = "macos")]
                return quartz::render(buf, options);
                #[cfg(not(target_os = "macos"))]
                panic!("Quartz backend is only available on macOS");
            }
            #[cfg(feature = "hayro")]
            Backend::Hayro => return render_hayro(buf, options),
            #[cfg(not(feature = "hayro"))]
            Backend::Hayro => panic!("Hayro backend requires the 'hayro' feature"),
            _ => {}
        }

        let request = RenderRequest {
            id: self.docker.next_id(),
            backend: backend.name(),
            scale: options.scale,
            pages: vec![],
            password: None,
            annotations: true,
            timeout_ms: 0,
            pdf: buf.to_vec(),
        };
        let mut pages = vec![];
        for response in self.docker.request(Request::Render(request), None)? {
            match response {
                Response::Page { png, .. } => pages.push(png),
                Response::PageFailed {
                    number, failure, ..
                } => return Err(format!("page {number} failed: {}", failure.message)),
                Response::Done {
                    failure: Some(failure),
                    ..
                } => return Err(format!("render failed: {}", failure.message)),
                _ => {}
            }
        }
        Ok(pages)
    }

    /// Render a PDF and return pixmaps with optional border.
    pub fn render_as_pixmap(
        &self,
        backend: &Backend,
        buf: &[u8],
        options: &RenderOptions,
        border_width: Option<f32>,
    ) -> Result<Vec<Pixmap>, String> {
        let pages = self.render(backend, buf, options)?;
        render_pages_to_pixmaps(&pages, backend.color(), border_width)
    }
}

/// The options that should be applied when rendering a PDF to a pixmap.
#[derive(Copy, Clone)]
pub struct RenderOptions {
    /// By how much the original size should be scaled.
    pub scale: f32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self { scale: 1.0 }
    }
}

/// A page rendered as a PNG image.
pub type RenderedPage = Vec<u8>;
/// A document rendered as PNG images.
pub type RenderedDocument = Vec<RenderedPage>;

/// A PDF rendering backend.
///
/// Each backend calls a command-line utility in the background (via Docker),
/// except for Quartz and Hayro which run natively.
#[derive(Copy, Clone, Eq, PartialEq)]
#[non_exhaustive]
pub enum Backend {
    /// The pdfium backend (via Docker).
    Pdfium,
    /// The mupdf backend (via Docker).
    Mupdf,
    /// The poppler backend (via Docker).
    Poppler,
    /// The quartz backend (macOS only, runs natively). Panics on non-macOS.
    Quartz,
    /// The pdf.js backend (via Docker).
    Pdfjs,
    /// The pdfbox backend (via Docker).
    Pdfbox,
    /// The ghostscript backend (via Docker).
    Ghostscript,
    /// The hayro backend (runs natively).
    Hayro,
    /// The serenity backend (SerenityOS LibPDF, via Docker).
    Serenity,
}

impl Backend {
    /// Get the name of the backend.
    pub fn name(&self) -> String {
        match self {
            Backend::Pdfium => "pdfium".to_string(),
            Backend::Mupdf => "mupdf".to_string(),
            Backend::Poppler => "poppler".to_string(),
            Backend::Quartz => "quartz".to_string(),
            Backend::Pdfjs => "pdfjs".to_string(),
            Backend::Pdfbox => "pdfbox".to_string(),
            Backend::Ghostscript => "ghostscript".to_string(),
            Backend::Hayro => "hayro".to_string(),
            Backend::Serenity => "serenity".to_string(),
        }
    }

    pub(crate) fn color(&self) -> (u8, u8, u8) {
        match self {
            Backend::Pdfium => (79, 184, 35),
            Backend::Mupdf => (34, 186, 184),
            Backend::Poppler => (227, 137, 20),
            Backend::Quartz => (234, 250, 60),
            Backend::Pdfjs => (48, 17, 207),
            Backend::Pdfbox => (237, 38, 98),
            Backend::Ghostscript => (235, 38, 218),
            Backend::Hayro => (57, 212, 116),
            Backend::Serenity => (148, 87, 235),
        }
    }
}

/// Helper function to convert rendered PNG pages to pixmaps with optional borders.
fn render_pages_to_pixmaps(
    pages: &[RenderedPage],
    color: (u8, u8, u8),
    border_width: Option<f32>,
) -> Result<Vec<Pixmap>, String> {
    let Some(border_width) = border_width else {
        return pages
            .iter()
            .map(|page| {
                Pixmap::decode_png(page).map_err(|_| "unable to generate pixmap".to_string())
            })
            .collect();
    };

    let mut pixmaps = vec![];

    for page in pages {
        let decoded = Pixmap::decode_png(page).unwrap();
        let width = imagesize::blob_size(page).unwrap().width as f32;
        let height = imagesize::blob_size(page).unwrap().height as f32;
        let border_width = min(width as u32, height as u32) as f32 * border_width;

        let actual_width = width + border_width;
        let actual_height = height + border_width;

        let path = {
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, 0.0);
            pb.line_to(width, 0.0);
            pb.line_to(width, height);
            pb.line_to(0.0, height);
            pb.close();
            pb.finish().unwrap()
        };

        let mut pixmap = Pixmap::new(actual_width as u32, actual_height as u32).unwrap();

        let mut stroke = Stroke::default();
        stroke.width = border_width;

        let mut paint = Paint::default();
        paint.set_color_rgba8(color.0, color.1, color.2, 255);

        pixmap.draw_pixmap(
            0,
            0,
            decoded.as_ref(),
            &PixmapPaint::default(),
            Transform::from_translate(border_width, border_width),
            None,
        );

        pixmap.stroke_path(
            &path,
            &paint,
            &stroke,
            Transform::from_translate(border_width / 2.0, border_width / 2.0),
            None,
        );
        pixmaps.push(pixmap);
    }

    Ok(pixmaps)
}

/// Render a PDF file using hayro.
#[cfg(feature = "hayro")]
fn render_hayro(buf: &[u8], options: &RenderOptions) -> Result<RenderedDocument, String> {
    let pdf = Pdf::new(Arc::new(buf.to_vec())).map_err(|e| format!("{:?}", e))?;
    let interpreter_settings = InterpreterSettings::default();

    let render_settings = RenderSettings {
        x_scale: options.scale,
        y_scale: options.scale,
        bg_color: AlphaColor::WHITE,
    };
    let cache = RenderCache::new();

    pdf.pages()
        .iter()
        .map(|page| {
            hayro::render(page, &cache, &interpreter_settings, &render_settings)
                .into_png()
                .map_err(|e| format!("{:?}", e))
        })
        .collect()
}
