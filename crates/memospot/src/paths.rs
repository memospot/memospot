//! User path policy: home-derived data and downloads directories.
//!
//! Resolution reads the environment and filesystem through [`PathEnv`], so
//! tests substitute a fake adapter and exercise the same seam callers cross.
//! Failures are returned, never silently turned into an empty path.

use homedir::HomeDirExt;
use log::warn;
use path_clean::PathClean;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// Host platform family consulted by the resolver.
///
/// Part of [`PathEnv`] so every platform branch compiles and is testable on
/// any host, instead of hiding behind `cfg` gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Platform {
    Windows,
    Linux,
    MacOs,
    Other,
}

/// Failure to expand a leading tilde in a user path.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HomeExpansionError {
    /// The named user does not exist in the user database.
    #[error("the user {0} does not exist in the user database")]
    MissingUser(String),
    /// The current user has no user-database entry.
    #[error("the current user (numeric id {0}) does not exist in the user database")]
    CurrentUserMissing(u32),
    /// No source could provide the home directory.
    #[error("could not determine the user home directory")]
    HomeUnavailable,
    /// The adapter reported another expansion failure.
    #[error("{0}")]
    Other(String),
}

impl From<homedir::Error> for HomeExpansionError {
    fn from(error: homedir::Error) -> Self {
        match error {
            homedir::Error::MissingEntry(user) => Self::MissingUser(user),
            homedir::Error::CurrentUserDoesNotExist(uid) => Self::CurrentUserMissing(uid),
            other => Self::Other(other.to_string()),
        }
    }
}

/// Environment and filesystem capabilities needed to resolve user paths.
///
/// The production adapter is [`SystemPathEnv`]. Tests implement this trait
/// with maps and sets, which also lets platform-specific resolution run on
/// any host.
pub(crate) trait PathEnv {
    /// Current user home directory.
    fn home(&self) -> Option<PathBuf>;
    /// Expand a leading `~` in a user path.
    ///
    /// Bare `~` resolves against the current user's home directory.
    /// `~user` support depends on the adapter; adapters without a user
    /// database reject it. Paths without a leading tilde are unchanged.
    fn expand_home(&self, path: &Path) -> Result<PathBuf, HomeExpansionError>;
    /// Environment variable value by name.
    fn var(&self, name: &str) -> Option<String>;
    /// Whether the path exists, as a file or directory.
    fn exists(&self, path: &Path) -> bool;
    /// Whether the path is an existing directory.
    fn is_dir(&self, path: &Path) -> bool;
    /// Read a file as UTF-8, or `None` when it cannot be read.
    fn read_to_string(&self, path: &Path) -> Option<String>;
    /// Process working directory.
    fn current_dir(&self) -> Option<PathBuf>;
    /// Host platform family.
    fn platform(&self) -> Platform;
    /// Place a Windows drive-relative path (`C:foo`, a prefix without a
    /// root) against the per-drive working directory.
    ///
    /// Returns `None` when the path needs no such placement or the platform
    /// has no drive prefixes. A returned path is absolute. Only the operating
    /// system knows the working directory of a drive other than the process
    /// one.
    fn resolve_drive_relative(&self, path: &Path) -> Option<PathBuf>;
    /// String value from a Windows registry key, `None` off Windows.
    fn registry_string(&self, key: &str, name: &str) -> Option<String>;
}

/// Real environment and filesystem adapter.
pub(crate) struct SystemPathEnv;

impl PathEnv for SystemPathEnv {
    fn home(&self) -> Option<PathBuf> {
        home::home_dir()
    }

    fn expand_home(&self, path: &Path) -> Result<PathBuf, HomeExpansionError> {
        path.expand_home().map_err(HomeExpansionError::from)
    }

    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn current_dir(&self) -> Option<PathBuf> {
        std::env::current_dir().ok()
    }

    fn platform(&self) -> Platform {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Other
        }
    }

    fn resolve_drive_relative(&self, path: &Path) -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            let prefix_only = matches!(
                path.components().next(),
                Some(std::path::Component::Prefix(_))
            ) && !path.is_absolute();
            if prefix_only {
                return std::path::absolute(path)
                    .ok()
                    .filter(|path| path.is_absolute());
            }
            None
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = path;
            None
        }
    }

    fn registry_string(&self, key: &str, name: &str) -> Option<String> {
        #[cfg(target_os = "windows")]
        {
            use winreg::RegKey;
            use winreg::enums::HKEY_CURRENT_USER;
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            hkcu.open_subkey(key)
                .ok()?
                .get_value::<String, _>(name)
                .ok()
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (key, name);
            None
        }
    }
}

/// Failure to resolve a user path.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PathError {
    /// No source (home, environment, or registry) could produce the path.
    #[error("could not determine the user home directory")]
    HomeUnavailable,
    /// A relative path was given but could not be resolved to an absolute one.
    #[error("could not resolve a relative path to an absolute one")]
    CurrentDir,
    /// An existing path that must be a directory is something else.
    #[error("`{}` is not a directory", .0.display())]
    NotADirectory(PathBuf),
}

/// Keep an environment value only when it is not blank.
fn non_blank(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

/// Resolves user paths from an injected [`PathEnv`].
pub(crate) struct PathResolver<E: PathEnv> {
    env: E,
}

impl PathResolver<SystemPathEnv> {
    /// Build a resolver over the real environment.
    pub(crate) fn from_env() -> Self {
        Self::new(SystemPathEnv)
    }
}

impl<E: PathEnv> PathResolver<E> {
    /// Build a resolver over a supplied environment adapter.
    pub(crate) fn new(env: E) -> Self {
        Self { env }
    }

    /// Resolve the application data directory.
    ///
    /// Probes an existing `XDG_CONFIG_HOME/{app_name}` first, then
    /// `~/.{app_name}`; otherwise uses the platform default
    /// (`%LOCALAPPDATA%\{app_name}` on Windows, `~/.{app_name}` elsewhere).
    /// A blank or relative `XDG_CONFIG_HOME` is ignored, and sources that do
    /// not need the home directory are tried before it is required. The first
    /// existing candidate wins; when it is not a directory the resolution
    /// fails with [`PathError::NotADirectory`] instead of silently using
    /// another location. The conventional fallback is returned when nothing
    /// exists; the caller validates it before use.
    pub(crate) fn app_data(&self, app_name: &str) -> Result<PathBuf, PathError> {
        let home = self.env.home();
        let fallback = home.as_ref().map(|home| home.join(format!(".{app_name}")));

        let mut candidates: Vec<PathBuf> = Vec::new();
        let xdg_base = self
            .env
            .var("XDG_CONFIG_HOME")
            .filter(|dir| !dir.trim().is_empty() && Path::new(dir).is_absolute())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")));
        if let Some(base) = xdg_base {
            candidates.push(base.join(app_name));
        }
        if let Some(fallback) = &fallback {
            candidates.push(fallback.clone());
        }
        let windows_default = if self.env.platform() == Platform::Windows
            && let Some(app_data) = non_blank(self.env.var("LOCALAPPDATA"))
                .or_else(|| non_blank(self.env.var("APPDATA")))
        {
            let app_data = PathBuf::from(app_data);
            Some(if app_data.ends_with("Roaming") {
                app_data
                    .parent()
                    .map(|parent| parent.join("Local").join(app_name))
                    .unwrap_or_else(|| app_data.join(app_name))
            } else {
                app_data.join(app_name)
            })
        } else {
            None
        };
        if let Some(windows_default) = &windows_default {
            candidates.push(windows_default.clone());
        }

        for candidate in &candidates {
            if !self.env.exists(candidate) {
                continue;
            }
            return if self.env.is_dir(candidate) {
                Ok(candidate.clone())
            } else {
                Err(PathError::NotADirectory(candidate.clone()))
            };
        }

        windows_default
            .or(fallback)
            .ok_or(PathError::HomeUnavailable)
    }

    /// Resolve the user's Downloads directory.
    ///
    /// Windows reads the Downloads known folder from the registry, falling
    /// back to `%USERPROFILE%\Downloads`. Linux reads `XDG_DOWNLOAD_DIR`
    /// from `user-dirs.dirs`, falling back to `~/Downloads`. macOS uses
    /// `~/Downloads`. The home directory is only required when a source that
    /// needs it is reached.
    pub(crate) fn downloads(&self) -> Result<PathBuf, PathError> {
        let home = self.env.home();
        let resolved = match self.env.platform() {
            Platform::Windows => windows_downloads(&self.env, home.as_deref()),
            Platform::Linux => linux_downloads(&self.env, home.as_deref()),
            Platform::MacOs | Platform::Other => {
                home.as_deref().map(|home| home.join("Downloads"))
            }
        };

        resolved.ok_or(PathError::HomeUnavailable)
    }

    /// Make a path absolute and clean.
    ///
    /// Relative paths resolve against the working directory; a Windows
    /// drive-relative path (`C:foo`) is placed by the adapter, since only the
    /// operating system knows the per-drive working directory. Reports
    /// [`PathError::CurrentDir`] when no absolute result can be produced.
    pub(crate) fn absolute(&self, path: impl AsRef<Path>) -> Result<PathBuf, PathError> {
        let path = path.as_ref();
        if path.is_absolute() {
            return Ok(path.clean());
        }
        if let Some(placed) = self.env.resolve_drive_relative(path) {
            return if placed.is_absolute() {
                Ok(placed.clean())
            } else {
                Err(PathError::CurrentDir)
            };
        }

        let cwd = self.env.current_dir().ok_or(PathError::CurrentDir)?;
        let resolved = cwd.join(path).clean();
        if resolved.is_absolute() {
            Ok(resolved)
        } else {
            Err(PathError::CurrentDir)
        }
    }

    /// Expand a leading `~` through the injected [`PathEnv`].
    pub(crate) fn expand_home(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<PathBuf, HomeExpansionError> {
        self.env.expand_home(path.as_ref())
    }

    /// Resolve a configured Memos binary path to an absolute path.
    ///
    /// Trims whitespace, expands a leading `~`, and absolutizes against
    /// the working directory. Returns `None` when nothing is configured,
    /// the value is blank, or expansion or absolutization fails; failures
    /// are logged as warnings. Existence is never checked: the caller
    /// owns its fallback policy. Tilde expansion runs through the injected
    /// [`PathEnv`].
    pub(crate) fn configured_binary_path(&self, binary_path: Option<&str>) -> Option<PathBuf> {
        let trimmed = binary_path?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let expanded = match self.expand_home(trimmed) {
            Ok(expanded) => expanded,
            Err(error) => {
                warn!("failed to expand the Memos binary path: {error}");
                return None;
            }
        };
        match self.absolute(expanded) {
            Ok(absolute) => Some(absolute),
            Err(error) => {
                warn!("failed to resolve the Memos binary path: {error}");
                None
            }
        }
    }
}

/// Downloads known-folder GUID under the Explorer Shell Folders keys.
const DOWNLOADS_GUID: &str = "{374DE290-123F-4565-9164-39C4925E467B}";
/// Explorer key holding the resolved known folders.
const SHELL_FOLDERS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders";
/// Explorer key holding known folders with unexpanded environment variables.
const USER_SHELL_FOLDERS: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";

fn windows_downloads<E: PathEnv>(env: &E, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(value) = env.registry_string(USER_SHELL_FOLDERS, DOWNLOADS_GUID)
        && let Some(expanded) = expand_windows_env(value.trim(), |name| env.var(name))
        && !expanded.trim().is_empty()
    {
        return Some(PathBuf::from(expanded));
    }
    if let Some(value) = env.registry_string(SHELL_FOLDERS, DOWNLOADS_GUID)
        && !value.trim().is_empty()
    {
        return Some(PathBuf::from(value.trim()));
    }
    if let Some(profile) = non_blank(env.var("USERPROFILE")) {
        return Some(PathBuf::from(profile).join("Downloads"));
    }

    home.map(|home| home.join("Downloads"))
}

fn linux_downloads<E: PathEnv>(env: &E, home: Option<&Path>) -> Option<PathBuf> {
    let user_dirs = env
        .var("XDG_CONFIG_HOME")
        .filter(|dir| !dir.trim().is_empty() && Path::new(dir).is_absolute())
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".config")))
        .map(|base| base.join("user-dirs.dirs"));
    if let Some(user_dirs) = user_dirs
        && let Some(contents) = env.read_to_string(&user_dirs)
        && let Some(dir) =
            resolve_downloads_from_user_dirs(&contents, home.unwrap_or(Path::new("")))
        && (dir.is_absolute() || home.is_some())
    {
        return Some(dir);
    }

    home.map(|home| home.join("Downloads"))
}

/// Resolve the Downloads directory from `user-dirs.dirs` file contents.
///
/// Returns `None` when `XDG_DOWNLOAD_DIR` is absent, so the caller falls back
/// to `~/Downloads`. Relative values resolve against `home`.
fn resolve_downloads_from_user_dirs(contents: &str, home: &Path) -> Option<PathBuf> {
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "XDG_DOWNLOAD_DIR" {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2 {
            let bytes = value.as_bytes();
            if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
                || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
            {
                value = value[1..value.len() - 1].trim();
            }
        }
        if value.is_empty() {
            return None;
        }
        if value == "$HOME" || value == "${HOME}" || value == "$HOME/" {
            return Some(home.to_path_buf());
        }
        if let Some(rest) = value.strip_prefix("$HOME/") {
            return Some(home.join(rest));
        }
        if let Some(rest) = value.strip_prefix("${HOME}/") {
            return Some(home.join(rest));
        }
        let path = PathBuf::from(value);
        if path.is_absolute() {
            return Some(path);
        }
        return Some(home.join(path));
    }

    None
}

/// Expand `%NAME%` variables using `lookup`.
///
/// Returns `None` when a referenced variable has no value, so the caller
/// falls through to the next candidate instead of opening a mangled path.
fn expand_windows_env(value: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut expanded = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            expanded.push(c);
            continue;
        }
        let mut name = String::new();
        let mut closed = false;
        for next in chars.by_ref() {
            if next == '%' {
                closed = true;
                break;
            }
            name.push(next);
        }
        if closed && !name.is_empty() {
            expanded.push_str(&lookup(&name)?);
        } else {
            expanded.push('%');
            expanded.push_str(&name);
        }
    }

    Some(expanded)
}
