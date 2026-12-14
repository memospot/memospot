//! User path policy: home-derived data and downloads directories.
//!
//! Resolution reads the environment and filesystem through [`PathEnv`], so
//! tests substitute a fake adapter and exercise the same seam callers cross.
//! Failures are returned, never silently turned into an empty path.

use homedir::HomeDirExt;
use log::warn;
use path_clean::PathClean;
use std::path::{Path, PathBuf};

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::path::Component;

    struct FakePathEnv {
        home: Option<PathBuf>,
        vars: HashMap<String, String>,
        dirs: HashSet<PathBuf>,
        files: HashMap<PathBuf, String>,
        cwd: Option<PathBuf>,
        platform: Platform,
        drive_relative: HashMap<PathBuf, PathBuf>,
        registry: HashMap<(String, String), String>,
    }

    impl Default for FakePathEnv {
        fn default() -> Self {
            Self {
                home: None,
                vars: HashMap::new(),
                dirs: HashSet::new(),
                files: HashMap::new(),
                cwd: None,
                platform: SystemPathEnv.platform(),
                drive_relative: HashMap::new(),
                registry: HashMap::new(),
            }
        }
    }

    impl FakePathEnv {
        fn with_home(home: &str) -> Self {
            Self {
                home: Some(PathBuf::from(home)),
                ..Self::default()
            }
        }

        fn var(mut self, name: &str, value: &str) -> Self {
            self.vars.insert(name.to_string(), value.to_string());
            self
        }

        fn dir(mut self, path: impl Into<PathBuf>) -> Self {
            self.dirs.insert(path.into());
            self
        }

        fn file(mut self, path: impl Into<PathBuf>, contents: &str) -> Self {
            self.files.insert(path.into(), contents.to_string());
            self
        }

        fn cwd(mut self, path: impl Into<PathBuf>) -> Self {
            self.cwd = Some(path.into());
            self
        }

        fn platform(mut self, platform: Platform) -> Self {
            self.platform = platform;
            self
        }

        fn drive_relative(
            mut self,
            path: impl Into<PathBuf>,
            resolved: impl Into<PathBuf>,
        ) -> Self {
            self.drive_relative.insert(path.into(), resolved.into());
            self
        }

        fn registry(mut self, key: &str, name: &str, value: &str) -> Self {
            self.registry
                .insert((key.to_string(), name.to_string()), value.to_string());
            self
        }
    }

    impl PathEnv for FakePathEnv {
        fn home(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn expand_home(&self, path: &Path) -> Result<PathBuf, HomeExpansionError> {
            let mut components = path.components();
            let mut expanded = PathBuf::new();
            match components.next() {
                Some(Component::Normal(component)) => {
                    match component.to_str().and_then(|name| name.strip_prefix('~')) {
                        Some("") => {
                            expanded
                                .push(self.home().ok_or(HomeExpansionError::HomeUnavailable)?);
                        }
                        Some(user) => {
                            return Err(HomeExpansionError::MissingUser(user.to_string()));
                        }
                        None => expanded.push(component),
                    }
                }
                Some(component) => expanded.push(component),
                None => return Ok(expanded),
            }
            for component in components {
                expanded.push(component);
            }
            Ok(expanded)
        }

        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }

        fn exists(&self, path: &Path) -> bool {
            self.dirs.contains(path) || self.files.contains_key(path)
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.contains(path)
        }

        fn read_to_string(&self, path: &Path) -> Option<String> {
            self.files.get(path).cloned()
        }

        fn current_dir(&self) -> Option<PathBuf> {
            self.cwd.clone()
        }

        fn platform(&self) -> Platform {
            self.platform
        }

        fn resolve_drive_relative(&self, path: &Path) -> Option<PathBuf> {
            self.drive_relative.get(path).cloned()
        }

        fn registry_string(&self, key: &str, name: &str) -> Option<String> {
            self.registry
                .get(&(key.to_string(), name.to_string()))
                .cloned()
        }
    }

    fn resolver(env: FakePathEnv) -> PathResolver<FakePathEnv> {
        PathResolver::new(env)
    }

    #[test]
    fn app_data_reports_a_missing_home_directory() {
        // GIVEN an environment without a home directory or other source
        // WHEN resolving the application data directory
        // THEN the failure is reported instead of an empty path
        assert!(matches!(
            resolver(FakePathEnv::default()).app_data("memospot"),
            Err(PathError::HomeUnavailable)
        ));
    }

    #[test]
    fn app_data_returns_fallback_when_nothing_exists() {
        // GIVEN a home directory with no probed paths on disk
        // WHEN resolving
        // THEN the home dot-directory fallback is returned
        assert_eq!(
            resolver(FakePathEnv::with_home("/home/alice"))
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/home/alice/.memospot")
        );
    }

    #[test]
    fn app_data_prefers_existing_xdg_config_path() {
        // GIVEN an XDG config path that exists alongside a missing fallback
        let xdg = std::env::current_dir().expect("test cwd").join("xdg");
        let env = FakePathEnv::with_home("/home/alice")
            .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
            .dir(xdg.join("memospot"));

        // WHEN resolving with the XDG input present
        // THEN the existing XDG path wins over the fallback
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            xdg.join("memospot")
        );
    }

    #[test]
    fn app_data_uses_existing_xdg_path_without_a_home_directory() {
        // GIVEN an existing XDG config path and no resolvable home
        let xdg = std::env::current_dir().expect("test cwd").join("xdg");
        let env = FakePathEnv::default()
            .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
            .dir(xdg.join("memospot"));

        // WHEN resolving
        // THEN the XDG source resolves without requiring home
        assert_eq!(
            resolver(env).app_data("memospot").expect("xdg resolves"),
            xdg.join("memospot")
        );
    }

    #[test]
    fn app_data_uses_fallback_when_only_it_exists() {
        // GIVEN a missing XDG path and an existing home fallback
        let xdg = std::env::current_dir().expect("test cwd").join("xdg");
        let env = FakePathEnv::with_home("/home/alice")
            .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
            .dir("/home/alice/.memospot");

        // WHEN resolving with an XDG input that does not exist
        // THEN the fallback is returned
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/home/alice/.memospot")
        );
    }

    #[test]
    fn app_data_reports_a_non_directory_at_the_xdg_path() {
        // GIVEN a file, not a directory, where the XDG data directory would be
        let xdg = std::env::current_dir().expect("test cwd").join("xdg");
        let env = FakePathEnv::with_home("/home/alice")
            .var("XDG_CONFIG_HOME", &xdg.to_string_lossy())
            .file(xdg.join("memospot"), "not a directory");

        // WHEN resolving
        // THEN the existing non-directory is reported, not silently skipped
        assert!(matches!(
            resolver(env).app_data("memospot"),
            Err(PathError::NotADirectory(path)) if path == xdg.join("memospot")
        ));
    }

    #[test]
    fn app_data_reports_a_non_directory_at_the_windows_path() {
        // GIVEN a file where the Windows application data directory would be
        let env = FakePathEnv::with_home("/home/alice")
            .platform(Platform::Windows)
            .var("LOCALAPPDATA", "/local")
            .file("/local/memospot", "not a directory");

        // WHEN resolving
        // THEN it is reported exactly like an XDG non-directory
        assert!(matches!(
            resolver(env).app_data("memospot"),
            Err(PathError::NotADirectory(path))
                if path.as_path() == Path::new("/local/memospot")
        ));
    }

    #[test]
    fn app_data_resolves_windows_inputs_without_process_env() {
        // GIVEN no probed paths on disk and Windows-style env inputs
        let no_disk = FakePathEnv::with_home("/home/alice").platform(Platform::Windows);

        // WHEN LOCALAPPDATA is present it wins over APPDATA
        // THEN the local path is returned
        assert_eq!(
            resolver(
                no_disk
                    .var("LOCALAPPDATA", "/local")
                    .var("APPDATA", "/roaming")
            )
            .app_data("memospot")
            .expect("home is available"),
            PathBuf::from("/local/memospot")
        );

        // WHEN only a Roaming APPDATA is present
        // THEN it maps to the sibling Local directory
        assert_eq!(
            resolver(
                FakePathEnv::with_home("/home/alice")
                    .platform(Platform::Windows)
                    .var("APPDATA", "/foo/Roaming")
            )
            .app_data("memospot")
            .expect("home is available"),
            PathBuf::from("/foo/Local/memospot")
        );

        // WHEN only a plain APPDATA is present
        // THEN the app name is appended directly
        assert_eq!(
            resolver(
                FakePathEnv::with_home("/home/alice")
                    .platform(Platform::Windows)
                    .var("APPDATA", "/foo/Plain")
            )
            .app_data("memospot")
            .expect("home is available"),
            PathBuf::from("/foo/Plain/memospot")
        );
    }

    #[test]
    fn app_data_ignores_windows_variables_off_windows() {
        // GIVEN APPDATA is exported on a non-Windows host
        let env = FakePathEnv::with_home("/home/alice")
            .platform(Platform::Linux)
            .var("APPDATA", "/foo/Plain");

        // WHEN resolving
        // THEN the Windows-only variable is ignored
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/home/alice/.memospot")
        );
    }

    #[test]
    fn app_data_ignores_blank_or_relative_xdg_config_home() {
        // GIVEN invalid XDG values and the probe each would produce if used
        for value in ["", "   ", "relative/config"] {
            let env = FakePathEnv::with_home("/home/alice")
                .var("XDG_CONFIG_HOME", value)
                .dir(PathBuf::from(value).join("memospot"));

            // WHEN resolving
            // THEN the invalid value is ignored and the home fallback is returned
            assert_eq!(
                resolver(env)
                    .app_data("memospot")
                    .expect("home is available"),
                PathBuf::from("/home/alice").join(".memospot")
            );
        }
    }

    #[test]
    fn app_data_ignores_blank_windows_variables() {
        // GIVEN blank Windows variables on a Windows platform
        let env = FakePathEnv::with_home("/home/alice")
            .platform(Platform::Windows)
            .var("LOCALAPPDATA", "")
            .var("APPDATA", "   ");

        // WHEN resolving
        // THEN neither blank value becomes a relative path
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/home/alice/.memospot")
        );

        // AND a blank LOCALAPPDATA does not shadow a valid APPDATA
        let env = FakePathEnv::with_home("/home/alice")
            .platform(Platform::Windows)
            .var("LOCALAPPDATA", "")
            .var("APPDATA", "/foo/Roaming");
        assert_eq!(
            resolver(env)
                .app_data("memospot")
                .expect("home is available"),
            PathBuf::from("/foo/Local/memospot")
        );
    }

    #[test]
    fn downloads_reports_a_missing_home_directory() {
        // GIVEN an environment without a home directory or other source
        // WHEN resolving Downloads
        // THEN the failure is reported instead of a relative path
        assert!(matches!(
            resolver(FakePathEnv::default()).downloads(),
            Err(PathError::HomeUnavailable)
        ));
    }

    #[test]
    fn downloads_falls_back_to_home_downloads() {
        // GIVEN an environment with only a home directory
        // WHEN resolving Downloads
        // THEN the home Downloads directory is returned
        assert_eq!(
            resolver(FakePathEnv::with_home("/home/alice"))
                .downloads()
                .expect("home is available"),
            PathBuf::from("/home/alice/Downloads")
        );
    }

    #[test]
    fn linux_downloads_uses_injected_config_home_and_contents() {
        // GIVEN an injected XDG_CONFIG_HOME pointing at a user-dirs file
        let config_home = std::env::current_dir().expect("test cwd").join("config");
        let env = FakePathEnv::with_home("/home/alice")
            .platform(Platform::Linux)
            .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
            .file(
                config_home.join("user-dirs.dirs"),
                "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n",
            );

        // WHEN resolving Downloads through the resolver
        // THEN the path is read from the injected file and expanded
        assert_eq!(
            resolver(env).downloads().expect("home is available"),
            PathBuf::from("/home/alice").join("Downloads")
        );
    }

    #[test]
    fn linux_downloads_uses_absolute_entry_without_a_home_directory() {
        // GIVEN an absolute XDG_DOWNLOAD_DIR and no resolvable home
        let base = std::env::current_dir().expect("test cwd");
        let config_home = base.join("config");
        let downloads = base.join("shared");
        let contents = format!("XDG_DOWNLOAD_DIR={}\n", downloads.display());
        let env = FakePathEnv::default()
            .platform(Platform::Linux)
            .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
            .file(config_home.join("user-dirs.dirs"), &contents);

        // WHEN resolving Downloads
        // THEN the absolute entry resolves without requiring home
        assert_eq!(
            resolver(env).downloads().expect("absolute entry resolves"),
            downloads
        );
    }

    #[test]
    fn linux_downloads_falls_back_for_blank_or_missing_inputs() {
        // GIVEN a home directory with no readable user-dirs file
        // WHEN the config home is blank or relative
        // THEN it is ignored in favor of the default
        for config_home in ["   ", "relative/config"] {
            assert_eq!(
                resolver(
                    FakePathEnv::with_home("/home/alice")
                        .platform(Platform::Linux)
                        .var("XDG_CONFIG_HOME", config_home)
                )
                .downloads()
                .expect("home is available"),
                PathBuf::from("/home/alice/Downloads")
            );
        }

        // WHEN the user-dirs file cannot be read
        // THEN the default Downloads directory is returned
        let config_home = std::env::current_dir().expect("test cwd").join("config");
        assert_eq!(
            resolver(
                FakePathEnv::with_home("/home/alice")
                    .platform(Platform::Linux)
                    .var("XDG_CONFIG_HOME", &config_home.to_string_lossy())
            )
            .downloads()
            .expect("home is available"),
            PathBuf::from("/home/alice").join("Downloads")
        );
    }

    #[test]
    fn windows_downloads_prefers_registry_expanded_with_environment() {
        // GIVEN the Downloads known folder under User Shell Folders
        let env = FakePathEnv::with_home(r"C:\Users\alice")
            .platform(Platform::Windows)
            .registry(
                USER_SHELL_FOLDERS,
                DOWNLOADS_GUID,
                r"%USERPROFILE%\Downloads",
            )
            .var("USERPROFILE", r"C:\Users\alice");

        // WHEN resolving Downloads through the resolver
        // THEN the registry value is expanded through the environment
        assert_eq!(
            resolver(env).downloads().expect("home is available"),
            PathBuf::from(r"C:\Users\alice\Downloads")
        );
    }

    #[test]
    fn windows_downloads_falls_back_through_shell_folders_and_profile() {
        // GIVEN only the plain Shell Folders value
        let env = FakePathEnv::with_home(r"C:\Users\alice")
            .platform(Platform::Windows)
            .registry(SHELL_FOLDERS, DOWNLOADS_GUID, r"D:\Downloads");
        // WHEN resolving THEN the registry value is used verbatim
        assert_eq!(
            resolver(env).downloads().expect("registry resolves"),
            PathBuf::from(r"D:\Downloads")
        );

        // GIVEN no registry values and a user profile
        let env = FakePathEnv::with_home(r"C:\Users\alice")
            .platform(Platform::Windows)
            .var("USERPROFILE", r"C:\Users\alice");
        // WHEN resolving THEN the profile Downloads directory is used
        assert_eq!(
            resolver(env).downloads().expect("profile resolves"),
            PathBuf::from(r"C:\Users\alice").join("Downloads")
        );

        // GIVEN nothing at all
        let env = FakePathEnv::with_home(r"C:\Users\alice").platform(Platform::Windows);
        // WHEN resolving THEN the home Downloads directory is used
        assert_eq!(
            resolver(env).downloads().expect("home is available"),
            PathBuf::from(r"C:\Users\alice").join("Downloads")
        );
    }

    #[test]
    fn windows_downloads_uses_registry_without_a_home_directory() {
        // GIVEN a registry Downloads value and no resolvable home
        let env = FakePathEnv::default().platform(Platform::Windows).registry(
            SHELL_FOLDERS,
            DOWNLOADS_GUID,
            r"D:\Downloads",
        );

        // WHEN resolving Downloads
        // THEN the registry source resolves without requiring home
        assert_eq!(
            resolver(env).downloads().expect("registry resolves"),
            PathBuf::from(r"D:\Downloads")
        );
    }

    #[test]
    fn absolute_resolves_relative_paths_against_the_injected_cwd() {
        // GIVEN a working directory
        let cwd = std::env::current_dir().expect("test cwd");
        let env = FakePathEnv::with_home("/home/alice").cwd(cwd.clone());

        // WHEN resolving a relative path with redundant segments
        // THEN it is joined and cleaned
        assert_eq!(
            resolver(env)
                .absolute("data/../memos/./file.txt")
                .expect("cwd is available"),
            cwd.join("memos").join("file.txt")
        );
    }

    #[test]
    fn absolute_cleans_absolute_paths_without_a_cwd() {
        // GIVEN no working directory and a host-absolute input
        let base = std::env::current_dir().expect("test cwd");
        let input = base.join("data").join("..").join("memos");

        // WHEN resolving
        // THEN the path is cleaned without consulting the cwd
        assert_eq!(
            resolver(FakePathEnv::with_home("/home/alice"))
                .absolute(input)
                .expect("absolute path needs no cwd"),
            base.join("memos")
        );
    }

    #[test]
    fn absolute_uses_adapter_drive_relative_resolution() {
        // GIVEN an adapter that can place a drive-relative path
        let placed = std::env::current_dir().expect("test cwd").join("foo");
        let env = FakePathEnv::with_home("/home/alice")
            .cwd("/work/app")
            .drive_relative(r"C:foo", placed.clone());

        // WHEN resolving that path
        // THEN the adapter's absolute result is used instead of joining the cwd
        assert_eq!(
            resolver(env).absolute(r"C:foo").expect("adapter resolves"),
            placed
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn system_adapter_places_only_drive_relative_paths() {
        // GIVEN the real adapter on Windows
        let env = SystemPathEnv;

        // WHEN a path carries a drive prefix without a root
        // THEN it is placed absolutely
        let placed = env
            .resolve_drive_relative(Path::new(r"C:foo"))
            .expect("drive-relative path resolves");
        assert!(placed.is_absolute());

        // AND plain relative or rooted paths are left to the resolver
        assert_eq!(env.resolve_drive_relative(Path::new("foo")), None);
        assert_eq!(env.resolve_drive_relative(Path::new(r"\foo")), None);
    }

    #[test]
    fn absolute_reports_a_missing_working_directory() {
        // GIVEN no working directory
        // WHEN resolving a relative path
        // THEN the failure is reported
        assert!(matches!(
            resolver(FakePathEnv::with_home("/home/alice")).absolute("relative"),
            Err(PathError::CurrentDir)
        ));
    }

    #[test]
    fn expand_home_uses_injected_home_for_bare_tilde() {
        // GIVEN a fake environment with an injected home directory
        let home = std::env::current_dir().expect("test cwd").join("home");
        let env = FakePathEnv::with_home(&home.to_string_lossy());

        // WHEN expanding a tilde-prefixed path
        // THEN the injected home replaces the tilde
        assert_eq!(
            resolver(env)
                .expand_home("~/bin/memos")
                .expect("home is injected"),
            home.join("bin").join("memos")
        );

        // AND paths without a leading tilde are unchanged
        assert_eq!(
            resolver(FakePathEnv::default()).expand_home("data/~/memos"),
            Ok(PathBuf::from("data").join("~").join("memos"))
        );
    }

    #[test]
    fn expand_home_reports_missing_user_and_missing_home() {
        // GIVEN a fake environment with an injected home
        let home = std::env::current_dir().expect("test cwd").join("home");

        // WHEN expanding a named user's home
        // THEN it fails deliberately instead of reading the user database
        assert_eq!(
            resolver(FakePathEnv::with_home(&home.to_string_lossy())).expand_home("~bob/memos"),
            Err(HomeExpansionError::MissingUser("bob".to_string()))
        );

        // AND expanding a bare tilde without an injected home fails
        assert_eq!(
            resolver(FakePathEnv::default()).expand_home("~/memos"),
            Err(HomeExpansionError::HomeUnavailable)
        );
    }

    #[test]
    fn configured_binary_path_expands_tilde_through_injected_env() {
        // GIVEN a fake environment with an injected home and a padded
        // tilde-prefixed binary path
        let home = std::env::current_dir().expect("test cwd").join("home");
        let env = FakePathEnv::with_home(&home.to_string_lossy());

        // WHEN resolving the configured binary path
        // THEN it expands against the injected home
        assert_eq!(
            resolver(env).configured_binary_path(Some("  ~/bin/memos  ")),
            Some(home.join("bin").join("memos"))
        );

        // AND a named-user path fails without consulting the real environment
        let env = FakePathEnv::with_home(&home.to_string_lossy());
        assert_eq!(
            resolver(env).configured_binary_path(Some("~bob/memos")),
            None
        );
    }

    #[test]
    fn user_dirs_download_resolves_home_relative_and_absolute_entries() {
        // GIVEN user-dirs contents with home-relative and absolute entries
        let home = Path::new("/home/alice");
        // WHEN resolving each entry
        // THEN each maps to the expected absolute path
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n", home),
            Some(PathBuf::from("/home/alice/Downloads"))
        );
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=${HOME}/dl\n", home),
            Some(PathBuf::from("/home/alice/dl"))
        );
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=/srv/shared\n", home),
            Some(PathBuf::from("/srv/shared"))
        );
        assert_eq!(
            resolve_downloads_from_user_dirs(
                "# comment\nXDG_DOCUMENTS_DIR=\"$HOME/Documents\"\nXDG_DOWNLOAD_DIR=\"$HOME/data/downloads\"\n",
                home
            ),
            Some(PathBuf::from("/home/alice/data/downloads"))
        );
    }

    #[test]
    fn user_dirs_download_returns_none_when_missing_or_empty() {
        // GIVEN user-dirs contents without a usable download entry
        let home = Path::new("/home/alice");
        // WHEN resolving entries that are missing or empty
        // THEN none is returned so the caller falls back
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\n", home),
            None
        );
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=\"\"\n", home),
            None
        );

        // GIVEN entries with surrounding whitespace or a bare home reference
        // WHEN resolving them
        // THEN they expand against the injected home
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR = \"$HOME/Downloads\"\n", home),
            Some(PathBuf::from("/home/alice/Downloads"))
        );
        assert_eq!(
            resolve_downloads_from_user_dirs("XDG_DOWNLOAD_DIR=$HOME\n", home),
            Some(PathBuf::from("/home/alice"))
        );
    }

    #[test]
    fn windows_env_expansion_replaces_known_variables() {
        // GIVEN a lookup with known Windows variables
        // WHEN expanding paths that reference them
        // THEN the placeholders are replaced
        let expanded = expand_windows_env(r"%USERPROFILE%\Downloads", |name| {
            (name == "USERPROFILE").then(|| r"C:\Users\alice".to_string())
        });
        assert_eq!(expanded.as_deref(), Some(r"C:\Users\alice\Downloads"));

        let expanded = expand_windows_env(r"%A%\%B%", |name| match name {
            "A" => Some("a".to_string()),
            "B" => Some("b".to_string()),
            _ => None,
        });
        assert_eq!(expanded.as_deref(), Some(r"a\b"));
    }

    #[test]
    fn windows_env_expansion_fails_on_unknown_variables() {
        // GIVEN a lookup missing one referenced variable
        // WHEN expanding a path that needs it
        // THEN expansion fails so the caller tries the next candidate
        let expanded =
            expand_windows_env(r"%A%-%B%", |name| (name == "A").then(|| "a".to_string()));
        assert_eq!(expanded, None);
    }
}
