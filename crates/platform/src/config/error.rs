//! Errors produced while locating, parsing and validating the configuration file.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::AppError;

/// Path of the annotated example shipped with the repository.
pub const EXAMPLE_CONFIG_PATH: &str = "config/sylvode.example.toml";

/// Why a configuration file could not be turned into a usable [`super::SylvodeConfig`].
///
/// `Debug` is derived, which is safe because no variant carries a configuration *value*: the
/// parse variant keeps the parser message and a position, never the offending source line, and
/// the validation variant keeps issue descriptions written by this crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// No file exists at the requested path.
    NotFound { path: PathBuf },
    /// The file exists but could not be read.
    Unreadable { path: PathBuf, reason: String },
    /// The file is not well formed TOML, or does not match the expected shape.
    Malformed {
        path: PathBuf,
        line: usize,
        column: usize,
        reason: String,
    },
    /// The file parsed but one or more values are unusable.
    Invalid { path: PathBuf, issues: Vec<String> },
}

impl ConfigError {
    /// Builds the [`ConfigError::Malformed`] variant from a redacted TOML diagnostic.
    pub fn from_toml(path: &Path, error: &sv_credential::RedactedTomlError) -> Self {
        Self::Malformed {
            path: path.to_path_buf(),
            line: error.line,
            column: error.column,
            reason: error.to_string(),
        }
    }

    /// The file this error is about.
    pub fn path(&self) -> &Path {
        match self {
            Self::NotFound { path }
            | Self::Unreadable { path, .. }
            | Self::Malformed { path, .. }
            | Self::Invalid { path, .. } => path.as_path(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { path } => write!(
                f,
                "configuration file not found at {}. Sylvode is configured by file only and reads no \
                 environment variables: copy {EXAMPLE_CONFIG_PATH} to {default}, replace every \
                 replace_with_* placeholder (generate secrets with `openssl rand -hex 32`), then start the \
                 service from the directory that holds it or pass --config <path>",
                path.display(),
                default = super::DEFAULT_CONFIG_PATH,
            ),
            Self::Unreadable { path, reason } => {
                write!(f, "configuration file {} could not be read: {reason}", path.display())
            }
            Self::Malformed { path, reason, .. } => write!(
                f,
                "configuration file {} is malformed: {reason} (the offending \
                 line is not reproduced here because it may hold a secret)",
                path.display()
            ),
            Self::Invalid { path, issues } => {
                writeln!(
                    f,
                    "configuration file {} has {count} unusable {noun}:",
                    path.display(),
                    count = issues.len(),
                    noun = if issues.len() == 1 { "value" } else { "values" }
                )?;
                for issue in issues {
                    writeln!(f, "  - {issue}")?;
                }
                write!(
                    f,
                    "fix all of them in one pass; see {EXAMPLE_CONFIG_PATH} for the expected shape"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<ConfigError> for AppError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error.to_string())
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::pedantic,
    clippy::nursery
)]
mod tests {
    use super::ConfigError;
    use crate::error::AppError;
    use std::path::PathBuf;

    #[test]
    fn not_found_message_names_the_path_and_how_to_create_it() {
        let rendered = ConfigError::NotFound {
            path: PathBuf::from("/srv/sylvode/config/sylvode.toml"),
        }
        .to_string();
        assert!(rendered.contains("/srv/sylvode/config/sylvode.toml"), "{rendered}");
        assert!(rendered.contains("config/sylvode.example.toml"), "{rendered}");
        assert!(rendered.contains("--config"), "{rendered}");
    }

    #[test]
    fn invalid_message_lists_every_issue() {
        let rendered = ConfigError::Invalid {
            path: PathBuf::from("sylvode.toml"),
            issues: vec!["first".to_string(), "second".to_string(), "third".to_string()],
        }
        .to_string();
        assert!(rendered.contains("3 unusable values"), "{rendered}");
        assert!(rendered.contains("- first"), "{rendered}");
        assert!(rendered.contains("- second"), "{rendered}");
        assert!(rendered.contains("- third"), "{rendered}");
    }

    #[test]
    fn malformed_message_keeps_the_position_but_not_the_source_line() {
        let source = "[auth]\njwt_secret = [\nconfidential==\n]\n";
        let error = sv_credential::parse_toml_config::<toml::Value>(source).expect_err("should fail");
        let rendered = ConfigError::from_toml(&PathBuf::from("sylvode.toml"), &error).to_string();
        assert!(!rendered.contains("confidential"), "{rendered}");
        assert!(rendered.contains("line"), "{rendered}");
    }

    #[test]
    fn converts_into_the_platform_error_type() {
        let error: AppError = ConfigError::NotFound {
            path: PathBuf::from("sylvode.toml"),
        }
        .into();
        assert!(matches!(error, AppError::Config(_)));
        assert!(error.to_string().contains("sylvode.toml"));
    }
}
