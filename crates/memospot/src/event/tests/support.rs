use crate::event::EventEffects;
use crate::runtime_config::{AppState, ConfigStore};
use config::Config;
use std::path::PathBuf;
use std::sync::Mutex;
use tempfile::TempDir;
use url::Url;

/// Recording [`EventEffects`] adapter: supplies the main-window
/// answers a case needs and journals every effect in call order.
pub(super) struct RecordingEffects {
    pub(super) journal: Mutex<Vec<String>>,
    pub(super) has_main_window: bool,
    pub(super) main_title: String,
    pub(super) main_url: Option<Url>,
    pub(super) menu_visible: Option<bool>,
    pub(super) downloads: Result<PathBuf, String>,
    pub(super) reload_target: Option<Url>,
    pub(super) open_url_fails: bool,
    pub(super) open_path_fails: bool,
    pub(super) rebuild_menu_fails: bool,
}

impl Default for RecordingEffects {
    fn default() -> Self {
        Self {
            journal: Mutex::new(Vec::new()),
            has_main_window: true,
            main_title: "Memospot".to_string(),
            main_url: None,
            menu_visible: None,
            downloads: Ok(PathBuf::from("home").join("test").join("Downloads")),
            reload_target: None,
            open_url_fails: false,
            open_path_fails: false,
            rebuild_menu_fails: false,
        }
    }
}

impl RecordingEffects {
    fn record(&self, entry: String) {
        self.journal.lock().expect("journal lock").push(entry);
    }

    pub(super) fn journal(&self) -> Vec<String> {
        self.journal.lock().expect("journal lock").clone()
    }

    pub(super) fn journal_count(&self, entry: &str) -> usize {
        self.journal
            .lock()
            .expect("journal lock")
            .iter()
            .filter(|recorded| recorded.as_str() == entry)
            .count()
    }
}

impl EventEffects for RecordingEffects {
    fn has_main_window(&self) -> bool {
        self.has_main_window
    }

    fn main_window_title(&self) -> String {
        self.main_title.clone()
    }

    fn main_window_url(&self) -> Option<Url> {
        self.main_url.clone()
    }

    fn main_menu_visible(&self) -> Option<bool> {
        self.menu_visible
    }

    fn downloads_dir(&self) -> Result<PathBuf, String> {
        self.downloads.clone()
    }

    fn reload_url(&self) -> Option<Url> {
        self.reload_target.clone()
    }

    fn set_zoom(&self, zoom: f64) {
        self.record(format!("set_zoom:{zoom}"));
    }

    fn open_settings(&self) {
        self.record("open_settings".to_string());
    }

    fn open_server_updater(&self) {
        self.record("open_server_updater".to_string());
    }

    fn open_main_clone(&self, title: String) {
        self.record(format!("open_clone:{title}"));
    }

    fn open_url(&self, url: &str) -> anyhow::Result<()> {
        self.record(format!("open_url:{url}"));
        if self.open_url_fails {
            anyhow::bail!("open failed");
        }
        Ok(())
    }

    fn open_path(&self, path: &str) -> anyhow::Result<()> {
        self.record(format!("open_path:{path}"));
        if self.open_path_fails {
            anyhow::bail!("open failed");
        }
        Ok(())
    }

    fn check_for_updates(&self) {
        self.record("check_updates".to_string());
    }

    fn exit(&self, exit_code: i32) {
        self.record(format!("exit:{exit_code}"));
    }

    #[cfg(any(debug_assertions, feature = "devtools"))]
    fn open_devtools(&self) {
        self.record("devtools".to_string());
    }

    fn set_main_menu_visible(&self, is_visible: bool) {
        self.record(format!("set_menu_visible:{is_visible}"));
    }

    fn navigate_main(&self, url: Url) {
        self.record(format!("navigate:{url}"));
    }

    fn rebuild_menu(&self) -> anyhow::Result<()> {
        self.record("rebuild_menu".to_string());
        if self.rebuild_menu_fails {
            anyhow::bail!("rebuild failed");
        }
        Ok(())
    }

    fn persist_main_window_state(&self) {
        self.record("persist_main_window_state".to_string());
    }

    fn close_other_windows(&self) {
        self.record("close_other_windows".to_string());
    }

    #[cfg(target_os = "linux")]
    fn forward_dropped_files(&self, label: &str, paths: Vec<PathBuf>) {
        let joined = paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(",");
        self.record(format!("forward_drop:{label}:{joined}"));
    }
}

pub(super) fn event_state(dir: &TempDir) -> AppState {
    let config = Config::default();
    let store = ConfigStore::new(config.clone(), config, dir.path().join("memospot.yaml"));
    crate::runtime_config::test_support::app_state(&store, &dir.path().join("memospot-data"))
}

pub(super) fn zoom_level(state: &AppState) -> f64 {
    *state.zoom_level.read().expect("zoom lock")
}

pub(super) fn set_initial_zoom(state: &AppState, zoom: f64) {
    *state.zoom_level.write().expect("zoom lock") = zoom;
}

pub(super) fn url(value: &str) -> Url {
    value.parse().expect("test URL should parse")
}
