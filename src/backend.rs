use std::fmt;
use std::str::FromStr;

/// A PDF rendering backend.
///
/// Quartz and Hayro run in the calling process; all others run in sitro's Docker image.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum Backend {
    /// PDFium, the engine of Google Chrome.
    Pdfium,
    /// MuPDF.
    Mupdf,
    /// Poppler, used by Evince and other GNOME applications.
    Poppler,
    /// Quartz (PDFKit), the engine of Apple Preview. Only available on macOS.
    Quartz,
    /// pdf.js, the engine of Firefox.
    Pdfjs,
    /// Apache PDFBox.
    Pdfbox,
    /// Ghostscript.
    Ghostscript,
    /// hayro. Needs the `hayro` feature.
    Hayro,
    /// LibPDF of SerenityOS.
    Serenity,
}

impl Backend {
    /// Every backend.
    pub const ALL: &'static [Backend] = &[
        Backend::Pdfium,
        Backend::Mupdf,
        Backend::Poppler,
        Backend::Quartz,
        Backend::Pdfjs,
        Backend::Pdfbox,
        Backend::Ghostscript,
        Backend::Hayro,
        Backend::Serenity,
    ];

    /// The backend's name, as accepted by [`FromStr`].
    pub fn name(self) -> &'static str {
        match self {
            Backend::Pdfium => "pdfium",
            Backend::Mupdf => "mupdf",
            Backend::Poppler => "poppler",
            Backend::Quartz => "quartz",
            Backend::Pdfjs => "pdfjs",
            Backend::Pdfbox => "pdfbox",
            Backend::Ghostscript => "ghostscript",
            Backend::Hayro => "hayro",
            Backend::Serenity => "serenity",
        }
    }

    /// Whether the backend runs in the calling process instead of the Docker image.
    pub fn is_native(self) -> bool {
        matches!(self, Backend::Quartz | Backend::Hayro)
    }
}

impl fmt::Display for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Backend {
    type Err = UnknownBackend;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Backend::ALL
            .iter()
            .copied()
            .find(|b| b.name() == s)
            .ok_or_else(|| UnknownBackend(s.to_string()))
    }
}

/// The error for a backend name that [`Backend::from_str`] doesn't know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownBackend(pub String);

impl fmt::Display for UnknownBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown backend `{}`", self.0)
    }
}

impl std::error::Error for UnknownBackend {}
