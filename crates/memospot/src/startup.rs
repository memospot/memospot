//! Startup resolution.
//!
//! One call resolves everything `run()` needs before building the Tauri
//! application: the ensured data directory, the loaded configuration, the
//! effective Memos settings, the server target, the Memos binary, updater
//! due-ness, and the window title.
//!
//! Ordering invariants the caller must not reorder:
//! - orphaned-server recovery runs before port resolution, with the
//!   effective settings (including debug overrides); a blocked
//!   recovery aborts resolution only once the resolved target is
//!   known to be managed,
//! - the resolved port is persisted into the current configuration only
//!   when `is_debug` is false; debug overrides never reach the file,
//! - `initial_config` is cloned from the loaded configuration before any
//!   startup mutation (resolved port, updater timestamp).
//!
//! Failures are returned as [`StartupError`] variants carrying data only;
//! the caller owns reporting them (panic dialogs with localized copy).
//!
//! Configuration-provided process env vars are applied by the caller after
//! resolution, so they do not influence sandbox detection or binary
//! search during the plan.

use crate::init::check_writable;
use crate::managed_server::RecoveryOutcome;
use crate::paths::PathResolver;
use crate::remote::{ServerTarget, resolve_server_target};
#[cfg(any(debug_assertions, test))]
use crate::runtime_config::apply_debug_overrides;
use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
use crate::updater;
use config::{Config, Memos};
use dialog::*;
use log::{debug, info, warn};
use std::env;
use std::env::consts::OS;
use std::fs;
use std::path::{Path, PathBuf};

/// Why startup resolution failed.
///
/// Variants carry the context the dialog copy needs (paths, reasons) and
/// nothing localized; mapping them to user-facing copy is the caller's job.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupError {
    /// The application data directory could not be created.
    DataDirectoryCreate { path: PathBuf, error: String },
    /// The application data path exists but is not a directory.
    DataDirectoryIsFile { path: PathBuf },
    /// The application data directory is not writable.
    DataDirectoryNotWritable { path: PathBuf, error: String },
    /// The configuration file could not be created.
    ConfigFileCreate { path: PathBuf, error: String },
    /// The configuration path is a directory.
    ConfigIsDirectory { path: PathBuf },
    /// The configuration file is not writable.
    ConfigNotWritable { path: PathBuf, error: String },
    /// A configured custom Memos data directory could not be resolved.
    CustomMemosDataDirectory { path: PathBuf },
    /// An existing Memos database file is not writable.
    DatabaseFileNotWritable { path: PathBuf, error: String },
    /// No free port is available.
    NoFreePort,
    /// A verified orphaned Memos server from a previous run is still
    /// running on the same database and could not be terminated, so
    /// no second managed server may be spawned.
    OrphanedServerUnterminable {
        port: u16,
        pid: u32,
        executable: PathBuf,
        config_path: PathBuf,
    },
    /// The Memos server binary was not found in any searched location.
    MemosBinaryNotFound,
}

/// Configuration loader behind [`Ports::load_config`].
type LoadConfig = dyn Fn(&Path) -> Result<Config, StartupError>;

/// Host effects the plan cannot own: interactive configuration loading,
/// the free-port probe, and orphaned-server recovery.
///
/// Production closes over the real wiring; tests stub each field. The
/// probe field accepts `portpicker::find_free_port` directly.
pub struct Ports {
    pub load_config: Box<LoadConfig>,
    pub find_free_port: Box<dyn Fn(u16) -> Option<u16>>,
    pub recover_orphaned: Box<dyn Fn(&Memos) -> RecoveryOutcome>,
}

/// Host-derived values the plan needs but does not produce.
///
/// Paths, version, clock, sandbox detection, and build mode arrive as
/// plain values so plan tests run deterministically with temp directories.
pub struct StartupInputs {
    /// Resolved application data directory (not yet ensured to exist).
    pub memospot_data: PathBuf,
    /// Current executable directory, searched for the Memos binary.
    pub memospot_cwd: PathBuf,
    /// Application version from the Tauri package info.
    pub app_version: String,
    /// Current Unix time in seconds.
    pub now_secs: u64,
    /// Whether the app runs inside a Flatpak sandbox, captured from the
    /// process environment before resolution.
    pub is_flatpak: bool,
    /// Whether this is a debug build (overrides apply, port not persisted).
    pub is_debug: bool,
    /// Injected host effects.
    pub ports: Ports,
}

/// The whole startup decision: everything `run()` needs to execute.
///
/// `current_config` already carries startup mutations (resolved port in
/// release builds, updater timestamp when due); `initial_config` is the
/// configuration exactly as loaded, for baseline comparisons.
#[derive(Debug, PartialEq)]
pub struct StartupPlan {
    pub runtime: RuntimeContext,
    pub initial_config: Config,
    pub current_config: Config,
    pub updater_due: bool,
    pub main_title: String,
    /// Previous port with an unmanaged Memos responder, when startup
    /// will spawn the managed server on a different port.
    ///
    /// `Some` only for a managed target whose effective port differs
    /// from the previous port that answered; the caller owns reporting
    /// it as a non-blocking warning naming both ports.
    pub unmanaged_responder_port: Option<u16>,
}

/// Resolve the startup plan from the host inputs.
///
/// Orphan recovery always precedes the port probe. On failure the first
/// failing step's [`StartupError`] is returned and no later step runs.
pub fn resolve(inputs: StartupInputs) -> Result<StartupPlan, StartupError> {
    let StartupInputs {
        memospot_data,
        memospot_cwd,
        app_version,
        now_secs,
        is_flatpak,
        is_debug,
        ports,
    } = inputs;

    ensure_data_directory(&memospot_data)?;

    let config_path = memospot_data.join("memospot.yaml");
    let mut current_config = (ports.load_config)(&config_path)?;
    let initial_config = current_config.clone();

    // Effective Memos settings for the running server, including debug-only
    // overrides that never enter the current configuration.
    let mut effective_memos = current_config.memos.clone();
    #[cfg(any(debug_assertions, test))]
    if is_debug {
        apply_debug_overrides(&mut effective_memos);
    }

    // Cleanup orphaned Memos processes using the effective startup port.
    // Recovery runs here, before port resolution below replaces it.
    let recovery = (ports.recover_orphaned)(&effective_memos);

    let preferred_port = effective_memos.port.unwrap_or_default();
    let effective_port =
        (ports.find_free_port)(preferred_port).ok_or(StartupError::NoFreePort)?;
    effective_memos.port = Some(effective_port);
    if !is_debug {
        // Persist the resolved port in the current configuration, as before.
        // In debug builds the port override is runtime-only and must not
        // reach the configuration file.
        current_config.memos.port = Some(effective_port);
    }

    let server_target = resolve_server_target(&current_config, effective_port);
    let (memos_bin, server_target) =
        match find_memos(&effective_memos, &memospot_data, &memospot_cwd)? {
            MemosBinaryLookup::Usable(path) => (path, server_target),
            MemosBinaryLookup::ConfiguredInvalid(path) if server_target.is_managed() => {
                let target = ServerTarget::InvalidBinary {
                    path: path.to_string_lossy().into_owned(),
                };
                (path, target)
            }
            MemosBinaryLookup::ConfiguredInvalid(path) => (path, server_target),
        };

    // Fail closed only for a managed target: a verified orphan that
    // survived recovery would share its database with the server
    // about to spawn. Remote and invalid targets spawn no local
    // server, so the orphan never blocks them. Returning here keeps
    // the PID file and the configuration file untouched.
    let mut unmanaged_responder_port = None;
    match recovery {
        RecoveryOutcome::Blocked {
            pid,
            port,
            executable,
        } => {
            if server_target.is_managed() {
                return Err(StartupError::OrphanedServerUnterminable {
                    port,
                    pid,
                    executable,
                    config_path,
                });
            }
            warn!(
                "orphaned Memos server (PID: {pid}) could not be terminated, \
                 but no local server will be spawned for this target. Leaving it running…"
            );
        }
        RecoveryOutcome::UnmanagedResponder { port: prev_port } => {
            if server_target.is_managed() && prev_port != 0 && prev_port != effective_port {
                unmanaged_responder_port = Some(prev_port);
            } else {
                debug!(
                    "unmanaged Memos responder on port {prev_port} needs no warning for this target"
                );
            }
        }
        RecoveryOutcome::Clear => {}
    }

    let memos_data = memos_data_dir(&effective_memos, &memospot_data)?;
    let memos_db_file = database_file(&effective_memos, &memos_data)?;

    let user_agent = current_config
        .memospot
        .remote
        .user_agent
        .as_deref()
        .filter(|v| !v.is_empty() && current_config.memospot.remote.enabled.unwrap_or_default())
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            format!("Mozilla/5.0 (x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Memospot/{app_version}")
        });

    let updater_due = updater::enabled_for(&current_config, is_flatpak)
        && updater::due_at(&current_config, now_secs);
    if updater_due {
        current_config.memospot.updater.last_check = Some(now_secs);
    }

    let main_title = match &server_target {
        ServerTarget::Managed { .. } => {
            if is_debug {
                "Memospot - DEBUG".to_string()
            } else {
                "Memospot".to_string()
            }
        }
        ServerTarget::Remote { url } => {
            let url = url
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .trim_end_matches("/");
            format!("Memospot - {url}")
        }
        ServerTarget::Invalid { .. } | ServerTarget::InvalidBinary { .. } => {
            "Memospot".to_string()
        }
    };

    let runtime = RuntimeContext {
        paths: RuntimePaths {
            memos_bin,
            memos_data,
            memos_db_file,
            memospot_config_file: config_path,
            memospot_cwd,
            memospot_data,
        },
        active_server: ActiveServer {
            target: server_target,
            user_agent,
        },
        memos: effective_memos,
    };

    Ok(StartupPlan {
        runtime,
        initial_config,
        current_config,
        updater_due,
        main_title,
        unmanaged_responder_port,
    })
}

fn ensure_data_directory(path: &Path) -> Result<(), StartupError> {
    if !path.exists() {
        fs::create_dir_all(path).map_err(|error| StartupError::DataDirectoryCreate {
            path: path.to_path_buf(),
            error: error.to_string(),
        })?;
    }
    if !path.is_dir() {
        return Err(StartupError::DataDirectoryIsFile {
            path: path.to_path_buf(),
        });
    }
    check_writable(path).map_err(|error| StartupError::DataDirectoryNotWritable {
        path: path.to_path_buf(),
        error: error.to_string(),
    })?;
    Ok(())
}

/// Resolve the Memos data directory.
///
/// Use Memospot data directory if user-provided path is empty or ".".
/// Optionally, resolve a user-provided data directory.
fn memos_data_dir(memos: &Memos, memospot_data: &Path) -> Result<PathBuf, StartupError> {
    let data_str = memos.data.as_ref().map(|s| s.as_str().trim()).unwrap_or("");

    // Use Memospot data directory if user-provided path is empty or ".".
    // Prevents resolving data path to a non-writable directory,
    // like /usr/local/bin or "Program Files".
    if data_str.is_empty() || data_str == "." {
        return Ok(memospot_data.to_path_buf());
    }

    let resolver = PathResolver::from_env();
    let expanded_path = match resolver.expand_home(data_str) {
        Ok(path) => path,
        Err(error) => {
            warn!("failed to expand the Memos data directory: {error}");
            return Ok(memospot_data.to_path_buf());
        }
    };
    let path = resolver.absolute(expanded_path).unwrap_or_else(|error| {
        warn!("failed to resolve the Memos data directory: {error}");
        memospot_data.to_path_buf()
    });
    if path.exists() && path.is_dir() {
        return Ok(path);
    }

    Err(StartupError::CustomMemosDataDirectory { path })
}

/// Resolve the Memos database file, ensuring existing files are writable.
fn database_file(memos: &Memos, memos_data: &Path) -> Result<PathBuf, StartupError> {
    let db_file = &format!("memos_{}.db", memos.mode.as_deref().unwrap_or_default());
    let db_path = memos_data.join(db_file);
    let files = vec![
        db_path.with_extension("db"),
        db_path.with_extension("db-wal"),
        db_path.with_extension("db-shm"),
    ];
    for file in files {
        if !file.exists() {
            continue;
        }
        // Remove demo database.
        //
        // Demo database is not handled by
        // migrations and can prevent Memos from starting if the schema is outdated.
        if memos.demo == Some(true) || memos.mode.as_deref() == Some("demo") {
            match std::fs::remove_file(&file) {
                Ok(_) => warn!(
                    "Demo database \"{}\" removed.",
                    file.file_name().unwrap_or_default().to_string_lossy()
                ),
                Err(e) => warn_dialog!("Failed to remove demo database:\n{}", e),
            }
            continue;
        }
        check_writable(&file).map_err(|error| StartupError::DatabaseFileNotWritable {
            path: file.clone(),
            error: error.to_string(),
        })?;
    }
    Ok(db_path)
}

enum MemosBinaryLookup {
    Usable(PathBuf),
    ConfiguredInvalid(PathBuf),
}

/// Whether `path` is a regular file with executable permission bits on
/// platforms that expose them.
fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Locate the Memos server binary.
///
/// Look for Memos server binary in the following order:
/// 1. Provided Memos binary path from the configuration file; a non-blank
///    path that cannot resolve to an existing executable file is reported
///    as invalid instead of falling through to the search locations.
/// 2. Development server-dist binary (debug builds only).
/// 3. Memospot current working directory.
/// 4. Memospot data directory.
/// 5. `%PROGRAMFILES%\Memospot` and `%PROGRAMDATA%\memos` (Windows).
/// 6. /Applications/Memospot.app/Contents/MacOS (macOS).
/// 7. /usr/bin, /usr/local/bin, ~/.local/bin (Linux).
fn find_memos(
    memos: &Memos,
    memospot_data: &Path,
    memospot_cwd: &Path,
) -> Result<MemosBinaryLookup, StartupError> {
    let resolver = PathResolver::from_env();

    // A configured binary path is authoritative: it must resolve to an
    // existing executable file instead of silently falling back to the
    // search paths.
    if let Some(configured) = memos
        .binary_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        let Some(path) = resolver.configured_binary_path(Some(configured)) else {
            return Ok(MemosBinaryLookup::ConfiguredInvalid(PathBuf::from(
                configured,
            )));
        };
        if !is_executable_file(&path) {
            return Ok(MemosBinaryLookup::ConfiguredInvalid(path));
        }
        return Ok(MemosBinaryLookup::Usable(path));
    }

    #[cfg(debug_assertions)]
    {
        // cwd is target/debug/ on dev.
        let server_dist_dir = memospot_cwd
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("server-dist");

        let current_triple = env::var("TARGET_TRIPLE").unwrap_or_default();
        let binary = server_dist_dir.join(format!("memos-{current_triple}"));
        if binary.exists() {
            warn!("Using Memos server from {binary:?}");
            return Ok(MemosBinaryLookup::Usable(binary));
        }
    }

    let mut search_paths: Vec<PathBuf> =
        Vec::from([memospot_cwd.to_path_buf(), memospot_data.to_path_buf()]);

    // Fall backs.
    match OS {
        "windows" => {
            if let Ok(program_files) = env::var("PROGRAMFILES") {
                search_paths.push(PathBuf::from(program_files).join("Memospot"));
            }
            if let Ok(program_data) = env::var("PROGRAMDATA") {
                search_paths.push(PathBuf::from(program_data).join("memos"));
            }
        }
        "macos" => {
            search_paths.push(PathBuf::from("/Applications/Memospot.app/Contents/MacOS"));
        }
        "linux" => {
            search_paths.push(PathBuf::from("/usr/bin"));
            search_paths.push(PathBuf::from("/usr/local/bin"));
            match resolver.expand_home("~/.local/bin") {
                Ok(path) => search_paths.push(path),
                Err(error) => warn!("failed to expand the local binary directory: {error}"),
            }
        }
        _ => {}
    };

    let binary_name = match OS {
        "windows" => "memos.exe",
        _ => "memos",
    };

    debug!("Looking for Memos server at: {search_paths:?}");
    for path in search_paths {
        let memos_path = path.join(binary_name);
        if memos_path.exists() && memos_path.is_file() {
            info!("Memos server found at: {}", memos_path.to_string_lossy());
            return Ok(MemosBinaryLookup::Usable(memos_path));
        }
    }

    Err(StartupError::MemosBinaryNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::RemoteUrlErrorKind;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    const NOW_SECS: u64 = 2_000_000_000;

    struct Fixture {
        dir: TempDir,
        memospot_data: PathBuf,
        memospot_cwd: PathBuf,
        memos_bin: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new().expect("tempdir");
        let memospot_cwd = dir.path().join("cwd");
        fs::create_dir_all(&memospot_cwd).expect("cwd");
        let binary_name = if cfg!(windows) { "memos.exe" } else { "memos" };
        let memos_bin = memospot_cwd.join(binary_name);
        fs::write(&memos_bin, b"fixture").expect("binary fixture");
        Fixture {
            memospot_data: dir.path().join("memospot-data"),
            memospot_cwd,
            memos_bin,
            dir,
        }
    }

    fn make_executable(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).expect("executable permissions");
        }
        #[cfg(not(unix))]
        let _ = path;
    }

    fn config_with_port(port: u16) -> Config {
        let mut config = Config::default();
        config.memos.normalize();
        config.memos.port = Some(port);
        config
    }

    fn stub_ports(
        config: Config,
        probe: impl Fn(u16) -> Option<u16> + Send + 'static,
    ) -> Ports {
        Ports {
            load_config: Box::new(move |_| Ok(config.clone())),
            find_free_port: Box::new(probe),
            recover_orphaned: Box::new(|_| RecoveryOutcome::Clear),
        }
    }

    fn inputs(
        fixture: &Fixture,
        ports: Ports,
        is_debug: bool,
        is_flatpak: bool,
    ) -> StartupInputs {
        StartupInputs {
            memospot_data: fixture.memospot_data.clone(),
            memospot_cwd: fixture.memospot_cwd.clone(),
            app_version: "1.2.3".to_string(),
            now_secs: NOW_SECS,
            is_flatpak,
            is_debug,
            ports,
        }
    }

    fn expected_paths(fixture: &Fixture, db_name: &str) -> RuntimePaths {
        RuntimePaths {
            memos_bin: fixture.memos_bin.clone(),
            memos_data: fixture.memospot_data.clone(),
            memos_db_file: fixture.memospot_data.join(db_name),
            memospot_config_file: fixture.memospot_data.join("memospot.yaml"),
            memospot_cwd: fixture.memospot_cwd.clone(),
            memospot_data: fixture.memospot_data.clone(),
        }
    }

    const USER_AGENT: &str = "Mozilla/5.0 (x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Memospot/1.2.3";

    #[test]
    fn managed_plan_persists_resolved_port_and_stamps_updater() {
        // GIVEN a configured port that the probe replaces with a free one
        let fixture = fixture();
        let config = config_with_port(5230);
        let ports = stub_ports(config.clone(), |_| Some(4243));

        // WHEN startup resolves in release mode
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the whole plan carries the persisted port, the initial
        // config untouched, and the updater timestamp stamped in current
        let mut effective_memos = config.memos.clone();
        effective_memos.port = Some(4243);
        let mut current_config = config.clone();
        current_config.memos.port = Some(4243);
        current_config.memospot.updater.last_check = Some(NOW_SECS);
        let expected = StartupPlan {
            runtime: RuntimeContext {
                paths: expected_paths(&fixture, "memos_prod.db"),
                active_server: ActiveServer {
                    target: ServerTarget::Managed {
                        url: "http://localhost:4243/".to_string(),
                    },
                    user_agent: USER_AGENT.to_string(),
                },
                memos: effective_memos,
            },
            initial_config: config,
            current_config,
            updater_due: true,
            main_title: "Memospot".to_string(),
            unmanaged_responder_port: None,
        };
        assert_eq!(plan, expected);
    }

    #[test]
    fn debug_plan_never_persists_the_overridden_port() {
        // GIVEN a configured port and debug mode (override adds one)
        let fixture = fixture();
        let config = config_with_port(5230);
        let ports = stub_ports(config.clone(), Some);

        // WHEN startup resolves in debug mode
        let plan = resolve(inputs(&fixture, ports, true, false)).expect("plan");

        // THEN the effective port moved but the current config kept the
        // configured port, and the title carries the debug suffix
        let mut effective_memos = config.memos.clone();
        effective_memos.mode = Some("demo".to_string());
        effective_memos.demo = Some(true);
        effective_memos.port = Some(5231);
        let mut current_config = config.clone();
        current_config.memospot.updater.last_check = Some(NOW_SECS);
        let expected = StartupPlan {
            runtime: RuntimeContext {
                paths: expected_paths(&fixture, "memos_demo.db"),
                active_server: ActiveServer {
                    target: ServerTarget::Managed {
                        url: "http://localhost:5231/".to_string(),
                    },
                    user_agent: USER_AGENT.to_string(),
                },
                memos: effective_memos,
            },
            initial_config: config,
            current_config,
            updater_due: true,
            main_title: "Memospot - DEBUG".to_string(),
            unmanaged_responder_port: None,
        };
        assert_eq!(plan, expected);
    }

    #[test]
    fn configured_binary_path_resolves_like_recovery() {
        // GIVEN a configured binary path padded with whitespace and a
        // redundant segment, pointing at an existing file
        let fixture = fixture();
        let custom = fixture.dir.path().join("custom-memos");
        fs::write(&custom, b"custom").expect("custom binary");
        make_executable(&custom);
        let padded = format!(
            "  {}  ",
            fixture
                .dir
                .path()
                .join("sub")
                .join("..")
                .join("custom-memos")
                .display()
        );
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(padded);
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the plan uses the trimmed, absolutized configured binary,
        // the same resolution recovery applies to previous settings
        assert_eq!(plan.runtime.paths.memos_bin, custom);
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::Managed {
                url: "http://localhost:5230/".to_string()
            }
        );
    }

    #[test]
    fn missing_configured_binary_path_reports_invalid_binary_instead_of_falling_back() {
        // GIVEN a configured binary path that does not exist, while a
        // fallback binary exists in the current working directory
        let fixture = fixture();
        let missing = fixture.dir.path().join("missing-memos");
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(missing.to_string_lossy().to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target reports the configured path instead of using the
        // binary found during search
        assert_eq!(plan.runtime.paths.memos_bin, missing);
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: missing.to_string_lossy().into_owned()
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn configured_binary_path_that_is_not_executable_reports_invalid_binary() {
        // GIVEN a configured binary path pointing at a non-executable file
        let fixture = fixture();
        let binary = fixture.dir.path().join("not-executable-memos");
        fs::write(&binary, b"binary").expect("binary file");
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(binary.to_string_lossy().to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target reports the configured path as an invalid binary
        assert_eq!(plan.runtime.paths.memos_bin, binary);
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: binary.to_string_lossy().into_owned()
            }
        );
    }

    #[test]
    fn configured_binary_path_that_is_a_directory_reports_invalid_binary() {
        // GIVEN a configured binary path pointing at a directory
        let fixture = fixture();
        let directory = fixture.dir.path().join("not-a-binary");
        fs::create_dir_all(&directory).expect("binary directory");
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(directory.to_string_lossy().to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target reports the configured directory
        assert_eq!(plan.runtime.paths.memos_bin, directory);
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: directory.to_string_lossy().into_owned()
            }
        );
    }

    #[test]
    fn unresolvable_configured_binary_path_reports_configured_value() {
        // GIVEN a configured path whose user home cannot be expanded
        let fixture = fixture();
        let configured = "~memospot-missing-user-378/memos";
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(configured.to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target reports the configured value
        assert_eq!(plan.runtime.paths.memos_bin, PathBuf::from(configured));
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: configured.to_string()
            }
        );
    }

    #[test]
    fn remote_target_ignores_unusable_configured_binary_path() {
        // GIVEN a valid remote target and an invalid configured local binary path
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memospot.remote.enabled = Some(true);
        config.memospot.remote.url = Some("https://example.com".to_string());
        config.memos.binary_path = Some(
            fixture
                .dir
                .path()
                .join("missing-memos")
                .to_string_lossy()
                .into_owned(),
        );
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the remote target remains active
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::Remote {
                url: "https://example.com/".to_string()
            }
        );
    }

    #[test]
    fn blocked_recovery_does_not_abort_invalid_binary_startup() {
        // GIVEN blocked orphan recovery and an invalid configured binary
        // on a managed target
        let fixture = fixture();
        let missing = fixture.dir.path().join("missing-memos");
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(missing.to_string_lossy().to_string());
        let ports = blocked_ports(config);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target reports the invalid binary instead of aborting
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: missing.to_string_lossy().into_owned()
            }
        );
    }

    #[test]
    fn unmanaged_responder_with_invalid_binary_is_discarded() {
        // GIVEN an unmanaged responder and an invalid configured binary
        // on a managed target
        let fixture = fixture();
        let missing = fixture.dir.path().join("missing-memos");
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some(missing.to_string_lossy().to_string());
        let ports = unmanaged_ports(config, |_| Some(4243));

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN no port warning is preserved because no server will spawn
        assert_eq!(plan.unmanaged_responder_port, None);
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::InvalidBinary {
                path: missing.to_string_lossy().into_owned()
            }
        );
    }

    #[test]
    fn blank_configured_binary_path_falls_back_to_search() {
        // GIVEN a blank configured binary path
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memos.binary_path = Some("   ".to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the binary from the search locations is used
        assert_eq!(plan.runtime.paths.memos_bin, fixture.memos_bin);
    }

    #[test]
    fn invalid_remote_resolves_to_recovery_plan_without_updater() {
        // GIVEN an enabled remote with an unparseable URL, in a sandbox
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memospot.remote.enabled = Some(true);
        config.memospot.remote.url = Some("not-a-url".to_string());
        let ports = stub_ports(config.clone(), Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, true)).expect("plan");

        // THEN the target is invalid, the title is plain, and no updater
        // timestamp was stamped
        let expected = StartupPlan {
            runtime: RuntimeContext {
                paths: expected_paths(&fixture, "memos_prod.db"),
                active_server: ActiveServer {
                    target: ServerTarget::Invalid {
                        display: "<invalid URL>".to_string(),
                        reason: RemoteUrlErrorKind::MissingScheme,
                    },
                    user_agent: USER_AGENT.to_string(),
                },
                memos: config.memos.clone(),
            },
            initial_config: config.clone(),
            current_config: config,
            updater_due: false,
            main_title: "Memospot".to_string(),
            unmanaged_responder_port: None,
        };
        assert_eq!(plan, expected);
    }

    #[test]
    fn remote_plan_carries_remote_title() {
        // GIVEN an enabled remote with a valid URL
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memospot.remote.enabled = Some(true);
        config.memospot.remote.url = Some("https://example.com".to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        // THEN the target is the remote URL and the title names its host
        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::Remote {
                url: "https://example.com/".to_string()
            }
        );
        assert_eq!(plan.main_title, "Memospot - example.com");
    }

    #[test]
    fn recovery_runs_before_probe_with_effective_settings() {
        // GIVEN debug mode, where the effective port differs from the file
        let fixture = fixture();
        let config = config_with_port(5230);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recovery_calls = calls.clone();
        let probe_calls = calls.clone();
        let ports = Ports {
            load_config: Box::new(move |_| Ok(config.clone())),
            find_free_port: Box::new(move |preferred| {
                probe_calls
                    .lock()
                    .expect("calls lock")
                    .push("probe".to_string());
                Some(preferred)
            }),
            recover_orphaned: Box::new(move |memos: &Memos| {
                recovery_calls
                    .lock()
                    .expect("calls lock")
                    .push(format!("recover:{}", memos.port.unwrap_or_default()));
                RecoveryOutcome::Clear
            }),
        };

        // WHEN startup resolves
        let _plan = resolve(inputs(&fixture, ports, true, false)).expect("plan");

        // THEN recovery saw the debug-overridden port before the probe ran
        assert_eq!(
            *calls.lock().expect("calls lock"),
            vec!["recover:5231".to_string(), "probe".to_string()]
        );
    }

    #[test]
    fn config_load_error_propagates_verbatim() {
        // GIVEN a config adapter that reports a directory at the config path
        let fixture = fixture();
        let ports = Ports {
            load_config: Box::new(|path: &Path| {
                Err(StartupError::ConfigIsDirectory {
                    path: path.to_path_buf(),
                })
            }),
            find_free_port: Box::new(Some),
            recover_orphaned: Box::new(|_| RecoveryOutcome::Clear),
        };

        // WHEN startup resolves
        let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

        // THEN the adapter's variant surfaces unchanged
        assert_eq!(
            error,
            StartupError::ConfigIsDirectory {
                path: fixture.memospot_data.join("memospot.yaml")
            }
        );
    }

    #[test]
    fn data_path_that_is_a_file_fails_resolution() {
        // GIVEN a regular file where the data directory must be created
        let fixture = fixture();
        fs::write(&fixture.memospot_data, b"not a directory").expect("data file");
        let ports = stub_ports(config_with_port(5230), Some);

        // WHEN startup resolves
        let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

        // THEN resolution fails with the is-a-file variant
        assert_eq!(
            error,
            StartupError::DataDirectoryIsFile {
                path: fixture.memospot_data
            }
        );
    }

    #[test]
    fn missing_custom_memos_data_directory_fails_resolution() {
        // GIVEN a configured custom Memos data directory that does not exist
        let fixture = fixture();
        let mut config = config_with_port(5230);
        let custom = fixture.dir.path().join("custom-missing");
        config.memos.data = Some(custom.to_string_lossy().to_string());
        let ports = stub_ports(config, Some);

        // WHEN startup resolves
        let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

        // THEN resolution fails with the unresolvable-directory variant
        assert_eq!(
            error,
            StartupError::CustomMemosDataDirectory { path: custom }
        );
    }

    fn blocked_ports(config: Config) -> Ports {
        Ports {
            load_config: Box::new(move |_| Ok(config.clone())),
            find_free_port: Box::new(Some),
            recover_orphaned: Box::new(|_| RecoveryOutcome::Blocked {
                pid: 4242,
                port: 5230,
                executable: PathBuf::from("/opt/memos/custom-memos"),
            }),
        }
    }

    #[test]
    fn blocked_recovery_aborts_managed_startup() {
        // GIVEN a verified orphan that survived recovery and a
        // managed target
        let fixture = fixture();
        let ports = blocked_ports(config_with_port(5230));

        // WHEN startup resolves THEN it fails closed with the
        // orphan's port, PID, executable, and the config path
        let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

        assert_eq!(
            error,
            StartupError::OrphanedServerUnterminable {
                port: 5230,
                pid: 4242,
                executable: PathBuf::from("/opt/memos/custom-memos"),
                config_path: fixture.memospot_data.join("memospot.yaml"),
            }
        );
    }

    #[test]
    fn blocked_recovery_does_not_abort_remote_startup() {
        // GIVEN a verified orphan that survived recovery and a
        // remote target, which never spawns a local server
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memospot.remote.enabled = Some(true);
        config.memospot.remote.url = Some("https://example.com".to_string());
        let ports = blocked_ports(config);

        // WHEN startup resolves THEN the plan still resolves to the
        // remote target
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        assert_eq!(
            plan.runtime.active_server.target,
            ServerTarget::Remote {
                url: "https://example.com/".to_string()
            }
        );
    }

    fn unmanaged_ports(
        config: Config,
        probe: impl Fn(u16) -> Option<u16> + Send + 'static,
    ) -> Ports {
        Ports {
            load_config: Box::new(move |_| Ok(config.clone())),
            find_free_port: Box::new(probe),
            recover_orphaned: Box::new(|_| RecoveryOutcome::UnmanagedResponder { port: 5230 }),
        }
    }

    #[test]
    fn unmanaged_responder_with_managed_target_preserved_in_plan() {
        // GIVEN an unmanaged responder on the previous port and a
        // managed target that resolves to a different port
        let fixture = fixture();
        let ports = unmanaged_ports(config_with_port(5230), |_| Some(4243));

        // WHEN startup resolves THEN the plan carries the previous
        // port for the caller's warning alongside the new port
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        assert_eq!(plan.unmanaged_responder_port, Some(5230));
        assert_eq!(plan.runtime.memos.port, Some(4243));
    }

    #[test]
    fn unmanaged_responder_with_remote_target_discarded() {
        // GIVEN an unmanaged responder and a remote target, which
        // never spawns a local server
        let fixture = fixture();
        let mut config = config_with_port(5230);
        config.memospot.remote.enabled = Some(true);
        config.memospot.remote.url = Some("https://example.com".to_string());
        let ports = unmanaged_ports(config, |_| Some(4243));

        // WHEN startup resolves THEN no warning is preserved
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        assert_eq!(plan.unmanaged_responder_port, None);
    }

    #[test]
    fn unmanaged_responder_with_same_port_discarded() {
        // GIVEN an unmanaged responder on a port the probe then
        // reuses, as when the responder exited between recovery and
        // the probe
        let fixture = fixture();
        let ports = unmanaged_ports(config_with_port(5230), Some);

        // WHEN startup resolves THEN no warning is preserved: there
        // is no drift to report
        let plan = resolve(inputs(&fixture, ports, false, false)).expect("plan");

        assert_eq!(plan.unmanaged_responder_port, None);
        assert_eq!(plan.runtime.memos.port, Some(5230));
    }

    #[test]
    fn exhausted_port_probe_fails_resolution() {
        // GIVEN a probe that finds no free port
        let fixture = fixture();
        let ports = stub_ports(config_with_port(5230), |_| None);

        // WHEN startup resolves
        let error = resolve(inputs(&fixture, ports, false, false)).unwrap_err();

        // THEN resolution fails with the no-free-port variant
        assert_eq!(error, StartupError::NoFreePort);
    }
}
