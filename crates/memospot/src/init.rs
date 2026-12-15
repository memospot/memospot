/// Runtime checks and initialization code.
///
/// Configuration loading returns [`crate::startup::StartupError`];
/// database migration keeps the historical panic-dialog behaviour.
mod environment;
mod logging;
mod setup;
mod webview;
mod writable;

pub use environment::set_env_vars;
pub use logging::setup_logger;
pub use setup::{load_config, migrate_database, resolve_data_path};
pub use webview::ensure_webview;
pub(crate) use writable::check_writable;
