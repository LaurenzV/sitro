use crate::protocol::{Failure, FailureKind, RenderRequest, Request, Response};
use crate::{Backend, Pages, RenderError, RenderOptions};
use std::path::PathBuf;
use std::sync::LazyLock;

mod docker;
#[cfg(feature = "hayro")]
mod hayro;
#[cfg(target_os = "macos")]
mod quartz;

const DOCKER_IMAGE: &str = include_str!("../../docker/backend-image.lock");

/// A page rendered as a PNG image.
pub type RenderedPage = Vec<u8>;
/// A document rendered as PNG images.
pub type RenderedDocument = Vec<RenderedPage>;

/// A renderer created with [`Renderer::new`], shared by the whole process.
pub static RENDER_INSTANCE: LazyLock<Renderer> = LazyLock::new(Renderer::new);

/// The result of [`Renderer::render_partial`].
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct PartialRender {
    /// The rendered pages with their numbers, counted from 1.
    pub pages: Vec<(u32, RenderedPage)>,
    /// The pages that failed, with the reason.
    pub failed_pages: Vec<(u32, RenderError)>,
    /// Why the render as a whole failed.
    pub error: Option<RenderError>,
}

impl PartialRender {
    pub(crate) fn failed(error: RenderError) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }
}

/// Renders PDFs with the different backends.
///
/// The Docker container starts with the first render that needs it, and starts again if it
/// stops. Native backends never need Docker.
pub struct Renderer {
    docker: docker::Docker,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer {
    /// A renderer configured from the environment, see [`RendererBuilder`].
    pub fn new() -> Self {
        Self::builder().build()
    }

    /// A builder that starts from the configuration of [`Renderer::new`].
    pub fn builder() -> RendererBuilder {
        RendererBuilder::from_env()
    }

    /// Renders the selected pages, failing if any of them can't be rendered.
    pub fn render(
        &self,
        backend: Backend,
        pdf: &[u8],
        options: &RenderOptions,
    ) -> Result<RenderedDocument, RenderError> {
        let mut partial = self.render_partial(backend, pdf, options);
        if let Some(error) = partial.error {
            return Err(error);
        }
        if !partial.failed_pages.is_empty() {
            let (number, error) = partial.failed_pages.swap_remove(0);
            return Err(match error {
                RenderError::Failed(m) => RenderError::Failed(format!("page {number}: {m}")),
                RenderError::Crashed(m) => RenderError::Crashed(format!("page {number}: {m}")),
                RenderError::Internal(m) => RenderError::Internal(format!("page {number}: {m}")),
                error => error,
            });
        }
        Ok(partial.pages.into_iter().map(|(_, png)| png).collect())
    }

    /// Renders the selected pages, keeping every page that could be rendered.
    pub fn render_partial(
        &self,
        backend: Backend,
        pdf: &[u8],
        options: &RenderOptions,
    ) -> PartialRender {
        if let Err(error) = validate(options) {
            return PartialRender::failed(error);
        }
        match backend {
            #[cfg(target_os = "macos")]
            Backend::Quartz => quartz::render(pdf, options),
            #[cfg(not(target_os = "macos"))]
            Backend::Quartz => PartialRender::failed(RenderError::Unsupported(
                "Quartz is only available on macOS".into(),
            )),
            #[cfg(feature = "hayro")]
            Backend::Hayro => hayro::render(pdf, options),
            #[cfg(not(feature = "hayro"))]
            Backend::Hayro => PartialRender::failed(RenderError::Unsupported(
                "hayro needs the `hayro` feature".into(),
            )),
            _ => self.render_docker(backend, pdf, options),
        }
    }

    /// The versions of the tools in the Docker image.
    pub fn versions(&self) -> Result<String, RenderError> {
        let id = self.docker.next_id();
        match self.docker.request(Request::Versions { id }, None)?.pop() {
            Some(Response::Versions { text, .. }) => Ok(text),
            _ => Err(RenderError::Failed(
                "unexpected response from the Docker container".into(),
            )),
        }
    }

    /// Whether the backend can render here: native backends need their platform or feature,
    /// the others a running Docker.
    pub fn is_available(&self, backend: Backend) -> bool {
        match backend {
            Backend::Quartz => cfg!(target_os = "macos"),
            Backend::Hayro => cfg!(feature = "hayro"),
            _ => self.docker.is_available(),
        }
    }

    fn render_docker(
        &self,
        backend: Backend,
        pdf: &[u8],
        options: &RenderOptions,
    ) -> PartialRender {
        let request = RenderRequest {
            id: self.docker.next_id(),
            backend: backend.name().to_string(),
            scale: options.scale,
            pages: match &options.pages {
                Pages::All => vec![],
                Pages::Only(pages) => pages.clone(),
            },
            password: options.password.clone(),
            annotations: options.annotations,
            timeout_ms: options
                .timeout
                .map_or(0, |t| t.as_millis().clamp(1, u64::MAX as u128) as u64),
            pdf: pdf.to_vec(),
        };
        let responses = match self
            .docker
            .request(Request::Render(request), options.timeout)
        {
            Ok(responses) => responses,
            Err(error) => return PartialRender::failed(error),
        };
        let mut pages = vec![];
        let mut result = PartialRender::default();
        for response in responses {
            match response {
                Response::Page { number, png, .. } => pages.push((number, png)),
                Response::PageFailed {
                    number, failure, ..
                } => result
                    .failed_pages
                    .push((number, failure_to_error(failure))),
                Response::Done { failure, .. } => result.error = failure.map(failure_to_error),
                _ => {}
            }
        }
        result.pages = order_pages(pages, &options.pages);
        result
    }
}

/// Configures a [`Renderer`].
///
/// The defaults come from the environment:
///
/// | Variable | Setting |
/// |---|---|
/// | `SITRO_DOCKER_IMAGE` | [`RendererBuilder::image`] |
/// | `SITRO_DOCKER` | [`RendererBuilder::docker`] |
/// | `SITRO_DOCKER_PLATFORM` | [`RendererBuilder::platform`] |
/// | `SITRO_NO_PULL` | [`RendererBuilder::pull`] (disabled unless empty, `0` or `false`) |
/// | `SITRO_MAX_JOBS` | [`RendererBuilder::max_jobs`] |
/// | `SITRO_JOB_MEMORY_MB` | [`RendererBuilder::job_memory_mb`] |
/// | `SITRO_CONTAINER_MEMORY_MB` | [`RendererBuilder::container_memory_mb`] |
#[derive(Clone, Debug)]
pub struct RendererBuilder {
    config: docker::Config,
}

impl RendererBuilder {
    fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            config: docker::Config {
                image: var("SITRO_DOCKER_IMAGE").unwrap_or_else(|| DOCKER_IMAGE.trim().to_string()),
                docker: var("SITRO_DOCKER").map(PathBuf::from),
                platform: var("SITRO_DOCKER_PLATFORM"),
                pull: var("SITRO_NO_PULL").is_none_or(|v| matches!(v.as_str(), "0" | "false")),
                max_jobs: var("SITRO_MAX_JOBS")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get())),
                job_memory_mb: var("SITRO_JOB_MEMORY_MB").and_then(|v| v.parse().ok()),
                container_memory_mb: var("SITRO_CONTAINER_MEMORY_MB").and_then(|v| v.parse().ok()),
            },
        }
    }

    /// The Docker image with the backends. Defaults to the image pinned for this version.
    pub fn image(mut self, image: impl Into<String>) -> Self {
        self.config.image = image.into();
        self
    }

    /// The `docker` executable. Defaults to the one on `PATH`, or Docker Desktop's.
    pub fn docker(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.docker = Some(path.into());
        self
    }

    /// The image platform to run, e.g. `linux/amd64`. Defaults to the host's.
    pub fn platform(mut self, platform: impl Into<String>) -> Self {
        self.config.platform = Some(platform.into());
        self
    }

    /// Whether a missing image may be pulled. Defaults to `true`.
    pub fn pull(mut self, pull: bool) -> Self {
        self.config.pull = pull;
        self
    }

    /// How many Docker renders may run at the same time. Defaults to the number of CPUs.
    pub fn max_jobs(mut self, max_jobs: usize) -> Self {
        self.config.max_jobs = max_jobs.max(1);
        self
    }

    /// The memory limit of one Docker render in MiB. Defaults to 4096.
    pub fn job_memory_mb(mut self, megabytes: u64) -> Self {
        self.config.job_memory_mb = Some(megabytes);
        self
    }

    /// The memory limit of the whole Docker container in MiB. Defaults to no limit.
    pub fn container_memory_mb(mut self, megabytes: u64) -> Self {
        self.config.container_memory_mb = Some(megabytes);
        self
    }

    /// Creates the renderer. This doesn't start Docker yet.
    pub fn build(self) -> Renderer {
        Renderer {
            docker: docker::Docker::new(self.config),
        }
    }
}

fn validate(options: &RenderOptions) -> Result<(), RenderError> {
    if !(options.scale.is_finite() && options.scale > 0.0) {
        return Err(RenderError::InvalidOptions(format!(
            "invalid scale {}",
            options.scale
        )));
    }
    if options.password.as_ref().is_some_and(|p| p.contains('\0')) {
        return Err(RenderError::InvalidOptions(
            "the password contains a NUL character".into(),
        ));
    }
    if let Pages::Only(pages) = &options.pages {
        if pages.is_empty() {
            return Err(RenderError::InvalidOptions("no pages were selected".into()));
        }
        if pages.contains(&0) {
            return Err(RenderError::InvalidOptions(
                "pages are numbered from 1".into(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn page_numbers(pages: &Pages, count: usize) -> Vec<u32> {
    match pages {
        Pages::All => (1..=count as u32).collect(),
        Pages::Only(pages) => pages.clone(),
    }
}

fn order_pages(pages: Vec<(u32, RenderedPage)>, selection: &Pages) -> Vec<(u32, RenderedPage)> {
    match selection {
        Pages::All => pages,
        Pages::Only(order) => {
            let by_number: std::collections::HashMap<u32, RenderedPage> =
                pages.into_iter().collect();
            order
                .iter()
                .filter_map(|n| by_number.get(n).map(|png| (*n, png.clone())))
                .collect()
        }
    }
}

fn failure_to_error(failure: Failure) -> RenderError {
    match failure.kind {
        FailureKind::Backend => RenderError::Failed(failure.message),
        FailureKind::Timeout => RenderError::Timeout,
        FailureKind::Crashed => RenderError::Crashed(failure.message),
        FailureKind::Unsupported => RenderError::Unsupported(failure.message),
        FailureKind::Internal => RenderError::Internal(failure.message),
    }
}
