#[cfg(feature = "hayro")]
use hayro::hayro_interpret::InterpreterSettings;
#[cfg(feature = "hayro")]
use hayro::hayro_syntax::Pdf;
#[cfg(feature = "hayro")]
use hayro::vello_cpu::color::AlphaColor;
#[cfg(feature = "hayro")]
use hayro::RenderCache;
#[cfg(feature = "hayro")]
use hayro::RenderSettings;
use std::cmp::min;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::{env, fs};
use tempfile::{Builder, TempDir};
use tiny_skia::{Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

#[cfg(target_os = "macos")]
mod quartz;

const DOCKER_IMAGE: &str = include_str!("../../docker/backend-image.lock");

/// Reads one render request per line and answers each with `<id> <exit status>`
/// once it is done. Requests run concurrently, so that a single container can
/// serve all rendering threads without a `docker exec` per render.
const REQUEST_LOOP: &str = r#"
echo ready
while read -r id backend scale; do
    dir="/work/$id"
    (/opt/bin/entrypoint.sh "$backend" "$scale" "$dir" > /dev/null 2> "$dir/stderr"; echo "$id $?") &
done
wait
"#;

/// The global render instance.
pub static RENDER_INSTANCE: LazyLock<Result<Renderer, String>> = LazyLock::new(|| Renderer::new());

/// The requests waiting for a response, or `None` once the container has exited.
type PendingRequests = Arc<Mutex<Option<HashMap<String, Sender<i32>>>>>;

/// The renderer used to render PDFs with different backends.
pub struct Renderer {
    work_dir: TempDir,
    requests: Mutex<ChildStdin>,
    pending: PendingRequests,
    #[allow(dead_code)]
    child: Child, // The container stops once its stdin is closed.
}

impl Renderer {
    fn new() -> Result<Self, String> {
        let docker_image =
            env::var("SITRO_DOCKER_IMAGE").unwrap_or_else(|_| DOCKER_IMAGE.trim().to_string());
        ensure_docker_image(&docker_image)?;
        let work_dir = Builder::new()
            .prefix("sitro")
            .tempdir()
            .map_err(|e| e.to_string())?;

        let mut child = Command::new("docker")
            .args(["run", "--rm", "-i", "--entrypoint", "bash", "-v"])
            .arg(format!("{}:/work:z", work_dir.path().to_string_lossy()))
            .arg(&docker_image)
            .args(["-c", REQUEST_LOOP])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to start docker: {e}"))?;

        let requests = child.stdin.take().unwrap();
        let mut responses = BufReader::new(child.stdout.take().unwrap());
        let mut errors = child.stderr.take().unwrap();

        let mut ready = String::new();
        if responses.read_line(&mut ready).is_err() || ready.trim() != "ready" {
            let mut error = String::new();
            let _ = errors.read_to_string(&mut error);
            let _ = child.wait();
            return Err(format!(
                "failed to start Docker container: {}",
                error.trim()
            ));
        }

        thread::spawn(move || io::copy(&mut errors, &mut io::sink()));

        let pending: PendingRequests = Arc::new(Mutex::new(Some(HashMap::new())));
        let reader_pending = pending.clone();
        thread::spawn(move || {
            let mut line = vec![];
            while matches!(responses.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                let text = String::from_utf8_lossy(&line);
                let mut parts = text.split_whitespace();
                if let (Some(id), Some(Ok(status))) =
                    (parts.next(), parts.next().map(str::parse::<i32>))
                {
                    let sender = reader_pending
                        .lock()
                        .unwrap()
                        .as_mut()
                        .and_then(|p| p.remove(id));
                    if let Some(sender) = sender {
                        let _ = sender.send(status);
                    }
                }
                line.clear();
            }

            *reader_pending.lock().unwrap() = None;
        });

        Ok(Self {
            work_dir,
            requests: Mutex::new(requests),
            pending,
            child,
        })
    }

    fn request(&self, backend: &Backend, scale: f32, render_id: &str) -> Result<i32, String> {
        let (sender, receiver) = channel();
        self.pending
            .lock()
            .unwrap()
            .as_mut()
            .ok_or("Docker container exited unexpectedly")?
            .insert(render_id.to_string(), sender);

        let line = format!("{render_id} {} {scale}\n", backend.name());
        if let Err(e) = self.requests.lock().unwrap().write_all(line.as_bytes()) {
            if let Some(pending) = self.pending.lock().unwrap().as_mut() {
                pending.remove(render_id);
            }
            return Err(format!("failed to send render request: {e}"));
        }

        receiver
            .recv()
            .map_err(|_| "Docker container exited unexpectedly".to_string())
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

        // Create a unique subdirectory for this render to allow parallel execution
        let render_id = uuid::Uuid::new_v4().to_string();
        let render_dir = self.work_dir.path().join(&render_id);
        fs::create_dir_all(&render_dir).map_err(|e| e.to_string())?;

        // Write input PDF
        fs::write(render_dir.join("file.pdf"), buf).map_err(|e| e.to_string())?;

        let status = self.request(backend, options.scale, &render_id);
        if status != Ok(0) {
            let stderr = fs::read_to_string(render_dir.join("stderr")).unwrap_or_default();
            let _ = fs::remove_dir_all(&render_dir);
            return Err(match status {
                Ok(_) => format!("render failed: {stderr}"),
                Err(e) => e,
            });
        }

        let result = read_output_files(&render_dir, r"(?m)out-(\d+).png");
        let _ = fs::remove_dir_all(&render_dir);
        result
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

fn ensure_docker_image(docker_image: &str) -> Result<(), String> {
    let inspect = Command::new("docker")
        .args(["image", "inspect", docker_image])
        .output()
        .map_err(|e| format!("failed to inspect Docker image: {e}"))?;

    if inspect.status.success() {
        return Ok(());
    }

    let pull = Command::new("docker")
        .args(["pull", docker_image])
        .output()
        .map_err(|e| format!("failed to pull Docker image: {e}"))?;

    if pull.status.success() {
        Ok(())
    } else {
        let error = String::from_utf8_lossy(&pull.stderr);
        let error = error.trim();
        Err(if error.is_empty() {
            format!("failed to pull Docker image: {}", pull.status)
        } else {
            format!("failed to pull Docker image: {error}")
        })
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

/// Read output PNG files from a directory, matching them against a pattern.
fn read_output_files(dir: &Path, out_file_pattern: &str) -> Result<RenderedDocument, String> {
    let mut out_files: Vec<(i32, PathBuf)> = fs::read_dir(dir)
        .map_err(|_| "failed to read output directory")?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter_map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| {
                    let captures = regex::Regex::new(out_file_pattern)
                        .unwrap()
                        .captures(name)?;
                    let num_str = captures.get(1)?;
                    let num: i32 = num_str.as_str().parse().ok()?;
                    Some((num, path.clone()))
                })
        })
        .collect::<Vec<_>>();

    out_files.sort_by_key(|e| e.0);

    let out_files = out_files.iter().map(|e| fs::read(&e.1).unwrap()).collect();

    Ok(out_files)
}
