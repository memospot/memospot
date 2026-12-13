use super::{UpdateEffects, UpdateFuture, check_for_updates};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Recording [`UpdateEffects`] adapter: supplies the answers a case
/// needs and journals every effect in call order. Installing records
/// the shutdown hook as ran when `shutdown_runs_on_install` is set,
/// mirroring the plugin invoking `on_before_exit` before installing.
struct RecordingUpdateEffects {
    journal: Mutex<Vec<String>>,
    available_version: Option<String>,
    check_error: Option<String>,
    install_confirmed: bool,
    manual_confirmed: bool,
    install_error: Option<String>,
    shutdown_runs_on_install: bool,
    shutdown_ran: AtomicBool,
}

impl Default for RecordingUpdateEffects {
    fn default() -> Self {
        Self {
            journal: Mutex::new(Vec::new()),
            available_version: Some("2.0.0".to_string()),
            check_error: None,
            install_confirmed: true,
            manual_confirmed: false,
            install_error: None,
            shutdown_runs_on_install: false,
            shutdown_ran: AtomicBool::new(false),
        }
    }
}

impl RecordingUpdateEffects {
    fn record(&self, entry: String) {
        self.journal.lock().expect("journal lock").push(entry);
    }

    fn journal(&self) -> Vec<String> {
        self.journal.lock().expect("journal lock").clone()
    }
}

impl UpdateEffects for RecordingUpdateEffects {
    fn find_available(&self) -> UpdateFuture<'_, Result<Option<String>, String>> {
        self.record("find_available".to_string());
        Box::pin(async move {
            if let Some(error) = &self.check_error {
                return Err(error.clone());
            }
            Ok(self.available_version.clone())
        })
    }

    fn confirm_install(&self, version: &str) -> bool {
        self.record(format!("confirm_install:{version}"));
        self.install_confirmed
    }

    fn install_available(&self) -> UpdateFuture<'_, Result<(), String>> {
        self.record("install_available".to_string());
        if self.shutdown_runs_on_install {
            self.shutdown_ran.store(true, Ordering::SeqCst);
        }
        Box::pin(async move {
            match &self.install_error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            }
        })
    }

    fn confirm_manual_install(&self, version: &str, error: &str) -> bool {
        self.record(format!("confirm_manual_install:{version}:{error}"));
        self.manual_confirmed
    }

    fn show_no_update(&self) {
        self.record("show_no_update".to_string());
    }

    fn show_check_failed(&self, error: &str) {
        self.record(format!("show_check_failed:{error}"));
    }

    fn open_release_page(&self) {
        self.record("open_release_page".to_string());
    }

    fn shutdown_ran(&self) -> bool {
        self.shutdown_ran.load(Ordering::SeqCst)
    }

    fn restart(&self) {
        self.record("restart".to_string());
    }
}

#[tokio::test]
async fn automatic_check_without_update_stays_silent() {
    // GIVEN an automatic check WHEN no update is available
    // THEN no message is shown.
    let effects = RecordingUpdateEffects {
        available_version: None,
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("automatic check should succeed");

    assert_eq!(effects.journal(), vec!["find_available".to_string()]);
}

#[tokio::test]
async fn manual_check_without_update_shows_message() {
    // GIVEN a manual check WHEN no update is available
    // THEN the no-update message is shown.
    let effects = RecordingUpdateEffects {
        available_version: None,
        ..Default::default()
    };

    check_for_updates(&effects, true)
        .await
        .expect("manual check should succeed");

    assert_eq!(
        effects.journal(),
        vec!["find_available".to_string(), "show_no_update".to_string()]
    );
}

#[tokio::test]
async fn declined_install_never_downloads() {
    // GIVEN an available update WHEN the user declines the install
    // prompt THEN nothing is downloaded or restarted.
    let effects = RecordingUpdateEffects {
        install_confirmed: false,
        ..Default::default()
    };

    check_for_updates(&effects, true)
        .await
        .expect("declined check should succeed");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string()
        ]
    );
}

#[tokio::test]
async fn install_failure_before_shutdown_declined_manual_prompt_keeps_running() {
    // GIVEN an install that fails before the shutdown hook ran WHEN
    // the user declines the manual prompt THEN the release page does
    // not open and the application keeps running.
    let effects = RecordingUpdateEffects {
        manual_confirmed: false,
        install_error: Some("boom".to_string()),
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("failed install should be handled");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string(),
            "install_available".to_string(),
            "confirm_manual_install:2.0.0:boom".to_string()
        ]
    );
}

#[tokio::test]
async fn install_failure_before_shutdown_accepted_manual_prompt_opens_page_without_restart() {
    // GIVEN an install that fails before the shutdown hook ran WHEN
    // the user accepts the manual prompt THEN the release page opens
    // and the application keeps running.
    let effects = RecordingUpdateEffects {
        manual_confirmed: true,
        install_error: Some("boom".to_string()),
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("failed install should be handled");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string(),
            "install_available".to_string(),
            "confirm_manual_install:2.0.0:boom".to_string(),
            "open_release_page".to_string()
        ]
    );
}

#[tokio::test]
async fn install_failure_after_shutdown_offers_release_page_and_restarts() {
    // GIVEN an install that fails after the shutdown hook ran WHEN
    // the user accepts the manual prompt THEN the release page opens
    // and the current version restarts.
    let effects = RecordingUpdateEffects {
        manual_confirmed: true,
        install_error: Some("boom".to_string()),
        shutdown_runs_on_install: true,
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("failed install should be handled");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string(),
            "install_available".to_string(),
            "confirm_manual_install:2.0.0:boom".to_string(),
            "open_release_page".to_string(),
            "restart".to_string()
        ]
    );
}

#[tokio::test]
async fn install_failure_after_shutdown_declined_manual_prompt_restarts_without_opening_page() {
    // GIVEN an install that fails after the shutdown hook ran WHEN
    // the user declines the manual prompt THEN the release page does
    // not open and the current version still restarts.
    let effects = RecordingUpdateEffects {
        manual_confirmed: false,
        install_error: Some("boom".to_string()),
        shutdown_runs_on_install: true,
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("failed install should be handled");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string(),
            "install_available".to_string(),
            "confirm_manual_install:2.0.0:boom".to_string(),
            "restart".to_string()
        ]
    );
}

#[tokio::test]
async fn successful_install_restarts() {
    // GIVEN an available update WHEN the user confirms and the
    // install succeeds THEN the application restarts.
    let effects = RecordingUpdateEffects {
        shutdown_runs_on_install: true,
        ..Default::default()
    };

    check_for_updates(&effects, false)
        .await
        .expect("successful install should succeed");

    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "confirm_install:2.0.0".to_string(),
            "install_available".to_string(),
            "restart".to_string()
        ]
    );
}

#[tokio::test]
async fn automatic_check_failure_propagates_without_further_effects() {
    // GIVEN an automatic check WHEN looking for an update fails THEN
    // the error propagates and no message is shown.
    let effects = RecordingUpdateEffects {
        check_error: Some("offline".to_string()),
        ..Default::default()
    };

    assert_eq!(
        check_for_updates(&effects, false).await,
        Err("offline".to_string())
    );
    assert_eq!(effects.journal(), vec!["find_available".to_string()]);
}

#[tokio::test]
async fn manual_check_failure_shows_feedback_and_propagates_error() {
    // GIVEN a manual check WHEN looking for an update fails THEN
    // failure feedback is shown and the error still propagates.
    let effects = RecordingUpdateEffects {
        check_error: Some("offline".to_string()),
        ..Default::default()
    };

    assert_eq!(
        check_for_updates(&effects, true).await,
        Err("offline".to_string())
    );
    assert_eq!(
        effects.journal(),
        vec![
            "find_available".to_string(),
            "show_check_failed:offline".to_string()
        ]
    );
}
