use std::fmt;

/// Why a render failed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderError {
    /// Docker isn't installed or running, the image couldn't be obtained, or the container
    /// didn't start.
    DockerUnavailable(String),
    /// The backend isn't available here, or doesn't support a requested option.
    Unsupported(String),
    /// The options are invalid for every backend, e.g. a scale of zero.
    InvalidOptions(String),
    /// The backend took longer than [`RenderOptions::timeout`](crate::RenderOptions::timeout).
    Timeout,
    /// The backend or its container crashed.
    Crashed(String),
    /// The backend reported an error, e.g. for a broken document or a wrong password.
    Failed(String),
    /// sitro itself failed, e.g. it couldn't start the backend or store its output.
    Internal(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::DockerUnavailable(m) => write!(f, "Docker is unavailable: {m}"),
            RenderError::Unsupported(m) => write!(f, "unsupported: {m}"),
            RenderError::InvalidOptions(m) => write!(f, "invalid options: {m}"),
            RenderError::Timeout => f.write_str("the render timed out"),
            RenderError::Crashed(m) => write!(f, "the backend crashed: {m}"),
            RenderError::Failed(m) => write!(f, "the render failed: {m}"),
            RenderError::Internal(m) => write!(f, "internal error: {m}"),
        }
    }
}

impl std::error::Error for RenderError {}
