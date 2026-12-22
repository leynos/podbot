//! Container-creation request values.
//!
//! [`CreateContainerRequest`] collects the image, security profile, labels,
//! bind mounts, and working directory needed to create a sandbox container.
//! The type validates inputs at construction so the create path can treat a
//! request as a trusted value object.

use camino::{Utf8Path, Utf8PathBuf};

use crate::config::AppConfig;
use crate::error::{ConfigError, PodbotError};

use super::{BindMount, ContainerSecurityOptions};

/// Container-creation request parameters.
#[derive(Clone, PartialEq, Eq)]
pub struct CreateContainerRequest {
    /// The container image to create from.
    image: String,

    /// Optional container name.
    name: Option<String>,

    /// Optional command to run in the container.
    cmd: Option<Vec<String>>,

    /// Optional environment variables in `KEY=value` form.
    env: Option<Vec<String>>,

    /// Ordered container labels.
    labels: Vec<(String, String)>,

    /// Bind mounts applied to the container.
    mounts: Vec<BindMount>,

    /// Optional working directory inside the container.
    working_dir: Option<String>,

    /// Security profile to apply.
    security: ContainerSecurityOptions,
}

impl std::fmt::Debug for CreateContainerRequest {
    /// Render the request with environment values redacted.
    ///
    /// Environment entries can carry credentials such as API keys. A derived
    /// representation would copy them into any debug log or formatted error.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env = self
            .env
            .as_ref()
            .map(|entries| format!("<{} entries redacted>", entries.len()));

        formatter
            .debug_struct("CreateContainerRequest")
            .field("image", &self.image)
            .field("name", &self.name)
            .field("cmd", &self.cmd)
            .field("env", &env)
            .field("labels", &self.labels)
            .field("mounts", &self.mounts)
            .field("working_dir", &self.working_dir)
            .field("security", &self.security)
            .finish()
    }
}

impl CreateContainerRequest {
    /// Create a request with image and security settings.
    ///
    /// # Parameters
    /// - `image`: Image reference recorded at creation time.
    /// - `security`: Security profile applied to the container.
    ///
    /// # Returns
    /// A request with no name, command, environment, labels, mounts, or
    /// working directory; those are set by the builders below.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::MissingRequired` when `image` is empty or
    /// whitespace-only.
    pub fn new(
        image: impl Into<String>,
        security: ContainerSecurityOptions,
    ) -> Result<Self, PodbotError> {
        let image_value = image.into();
        let validated_image = String::from(validate_image(&image_value)?);

        Ok(Self {
            image: validated_image,
            name: None,
            cmd: None,
            env: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            working_dir: None,
            security,
        })
    }

    /// Create a request from a resolved application configuration.
    ///
    /// This helper sources the image from `config.image` and security options
    /// from `config.sandbox`.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// use podbot::config::AppConfig;
    /// use podbot::engine::CreateContainerRequest;
    ///
    /// let mut config = AppConfig::default();
    /// config.image = Some(String::from("ghcr.io/example/sandbox:latest"));
    ///
    /// let request = CreateContainerRequest::from_app_config(&config);
    /// assert!(request.is_ok());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::MissingRequired` when `config.image` is missing,
    /// empty, or whitespace-only.
    pub fn from_app_config(config: &AppConfig) -> Result<Self, PodbotError> {
        let security = ContainerSecurityOptions::from_sandbox_config(&config.sandbox);
        Self::new(config.image.as_deref().unwrap_or_default(), security)
    }

    /// Attach an optional container name.
    ///
    /// # Parameters
    /// - `name`: Engine-visible name, or `None` to leave the container
    ///   unnamed. A blank value is discarded.
    ///
    /// # Returns
    /// The request with the name applied.
    #[must_use]
    pub fn with_name(mut self, name: Option<String>) -> Self {
        self.name = name.filter(|value| !value.trim().is_empty());
        self
    }

    /// Attach an optional command vector.
    ///
    /// # Parameters
    /// - `cmd`: Command argv, or `None` to use the image's default command.
    ///
    /// # Returns
    /// The request with the command applied.
    #[must_use]
    pub fn with_cmd(mut self, cmd: Option<Vec<String>>) -> Self {
        self.cmd = cmd;
        self
    }

    /// Attach optional environment entries.
    ///
    /// # Parameters
    /// - `env`: `KEY=value` entries, or `None` for no environment overrides.
    ///
    /// # Returns
    /// The request with the environment applied. The entries are redacted
    /// from `Debug` output.
    #[must_use]
    pub fn with_env(mut self, env: Option<Vec<String>>) -> Self {
        self.env = env;
        self
    }

    /// Attach ordered container labels.
    ///
    /// # Parameters
    /// - `labels`: Label pairs in display order.
    ///
    /// # Returns
    /// The request with the labels applied.
    #[must_use]
    pub fn with_labels(mut self, labels: Vec<(String, String)>) -> Self {
        self.labels = labels;
        self
    }

    /// Attach bind mounts.
    ///
    /// # Parameters
    /// - `mounts`: Validated mounts; each carries its own host source and
    ///   container target.
    ///
    /// # Returns
    /// The request with the mounts applied.
    #[must_use]
    pub fn with_mounts(mut self, mounts: Vec<BindMount>) -> Self {
        self.mounts = mounts;
        self
    }

    /// Attach an absolute working directory.
    ///
    /// # Parameters
    /// - `working_dir`: Absolute in-container path, or `None` for the image's
    ///   default. A blank value is discarded.
    ///
    /// # Returns
    /// The request with the working directory applied.
    ///
    /// # Errors
    ///
    /// Returns `ConfigError::InvalidValue` when the value is relative.
    pub fn with_working_dir(mut self, working_dir: Option<String>) -> Result<Self, PodbotError> {
        self.working_dir = match working_dir {
            Some(value) if !value.trim().is_empty() => {
                Some(validate_absolute_path(Utf8Path::new(&value), "working_dir")?.to_string())
            }
            _ => None,
        };
        Ok(self)
    }

    /// Return the configured image.
    ///
    /// # Returns
    /// The image reference recorded at creation.
    #[must_use]
    pub fn image(&self) -> &str {
        &self.image
    }

    /// Return the optional configured name.
    ///
    /// # Returns
    /// The container name, or `None` when unnamed.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Return the optional configured command.
    ///
    /// # Returns
    /// The command argv, or `None` for the image default.
    #[must_use]
    pub fn cmd(&self) -> Option<&[String]> {
        self.cmd.as_deref()
    }

    /// Return the optional configured environment list.
    ///
    /// # Returns
    /// The `KEY=value` entries, or `None` when unset.
    #[must_use]
    pub fn env(&self) -> Option<&[String]> {
        self.env.as_deref()
    }

    /// Return the configured labels in insertion order.
    ///
    /// # Returns
    /// The label pairs in insertion order.
    #[must_use]
    pub fn labels(&self) -> &[(String, String)] {
        &self.labels
    }

    /// Return the configured bind mounts.
    ///
    /// # Returns
    /// The mount list, each with its host source and container target.
    #[must_use]
    pub fn mounts(&self) -> &[BindMount] {
        &self.mounts
    }

    /// Return the optional working directory.
    ///
    /// # Returns
    /// The in-container working directory, or `None` when unset.
    #[must_use]
    pub fn working_dir(&self) -> Option<&str> {
        self.working_dir.as_deref()
    }

    /// Return the configured security options.
    ///
    /// # Returns
    /// The security profile applied to the container.
    #[must_use]
    pub const fn security(&self) -> &ContainerSecurityOptions {
        &self.security
    }
}

/// Reject a blank image; `CreateContainerRequest::new` returns `MissingRequired`.
pub(super) fn validate_image(image: &str) -> Result<&str, PodbotError> {
    let trimmed = image.trim();

    if trimmed.is_empty() {
        return Err(PodbotError::from(ConfigError::MissingRequired {
            field: String::from("image"),
        }));
    }

    Ok(trimmed)
}

/// Require an absolute container path, preserving its contents exactly.
///
/// Trimming would silently redirect `/srv/session ` to `/srv/session`, so
/// surrounding whitespace is rejected rather than discarded.
fn validate_absolute_path(
    path: &Utf8Path,
    field: &'static str,
) -> Result<Utf8PathBuf, PodbotError> {
    let value = path.as_str();

    if value.trim().is_empty() || !value.starts_with('/') {
        return Err(ConfigError::InvalidValue {
            field: String::from(field),
            reason: String::from("expected an absolute path"),
        }
        .into());
    }

    if value != value.trim() || value.contains('\0') {
        return Err(ConfigError::InvalidValue {
            field: String::from(field),
            reason: String::from("expected a path without surrounding whitespace"),
        }
        .into());
    }

    Ok(Utf8PathBuf::from(value))
}
