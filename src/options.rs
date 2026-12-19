use std::time::Duration;

/// How a PDF should be rendered.
///
/// Start from [`RenderOptions::default`] and adjust it with the `with_*` methods.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RenderOptions {
    /// The factor by which pages are scaled; 1 renders 72 pixels per inch.
    pub scale: f32,
    /// Which pages to render.
    pub pages: Pages,
    /// The password of an encrypted document.
    pub password: Option<String>,
    /// Whether annotations and form fields are rendered.
    pub annotations: bool,
    /// How long a Docker backend may take before it's stopped. Native backends can't be stopped.
    pub timeout: Option<Duration>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            pages: Pages::All,
            password: None,
            annotations: true,
            timeout: Some(Duration::from_secs(120)),
        }
    }
}

impl RenderOptions {
    /// Sets [`RenderOptions::scale`].
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// Sets [`RenderOptions::pages`].
    pub fn with_pages(mut self, pages: Pages) -> Self {
        self.pages = pages;
        self
    }

    /// Sets [`RenderOptions::password`].
    pub fn with_password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Sets [`RenderOptions::annotations`].
    pub fn with_annotations(mut self, annotations: bool) -> Self {
        self.annotations = annotations;
        self
    }

    /// Sets [`RenderOptions::timeout`].
    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }
}

/// A selection of pages.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pages {
    /// Every page of the document.
    All,
    /// These pages, numbered from 1, in this order.
    Only(Vec<u32>),
}

impl Pages {
    /// The given pages, numbered from 1.
    pub fn only(pages: impl IntoIterator<Item = u32>) -> Self {
        Pages::Only(pages.into_iter().collect())
    }
}
