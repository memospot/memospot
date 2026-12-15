use super::super::*;
use super::support::*;
use crate::runtime_config::test_support::{default_store, patch};
use serde_json::json;
use tempfile::TempDir;

/// One configuration change expressible through both commit entries.
#[derive(Clone, Copy)]
enum EntryScenario {
    Theme,
    Restart,
    Locale,
    InvalidRemote,
    PersistenceFailure,
}

impl EntryScenario {
    const ALL: [Self; 5] = [
        Self::Theme,
        Self::Restart,
        Self::Locale,
        Self::InvalidRemote,
        Self::PersistenceFailure,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Restart => "restart-required",
            Self::Locale => "locale",
            Self::InvalidRemote => "invalid remote",
            Self::PersistenceFailure => "persistence failure",
        }
    }

    /// The file (or path) this scenario's store persists to.
    fn config_file(self, dir: &TempDir) -> PathBuf {
        match self {
            Self::PersistenceFailure => dir.path().to_path_buf(),
            _ => dir.path().join("memospot.yaml"),
        }
    }

    fn store(self, dir: &TempDir) -> ConfigStore {
        match self {
            Self::InvalidRemote => remote_store(dir, true, "https://example.com/"),
            Self::PersistenceFailure => {
                ConfigStore::new(Config::default(), Config::default(), self.config_file(dir))
            }
            _ => default_store(dir),
        }
    }

    fn patch(self) -> Patch {
        match self {
            Self::Theme | Self::PersistenceFailure => {
                patch("/memospot/window/theme", json!("dark"))
            }
            Self::Restart => patch("/memos/port", json!(9999)),
            Self::Locale => patch("/memospot/window/locale", json!("es")),
            Self::InvalidRemote => patch("/memospot/remote/url", json!("not-a-url")),
        }
    }

    fn apply(self, config: &mut Config) {
        match self {
            Self::Theme | Self::PersistenceFailure => {
                config.memospot.window.theme = Some("dark".into());
            }
            Self::Restart => config.memos.port = Some(9999),
            Self::Locale => config.memospot.window.locale = Some("es".into()),
            Self::InvalidRemote => config.memospot.remote.url = Some("not-a-url".into()),
        }
    }

    /// Expected outcome, stated independently of either commit entry.
    fn expected(self) -> Expected {
        match self {
            Self::Theme => Expected::Committed {
                restart_required: false,
                locale_changed: false,
            },
            Self::Restart => Expected::Committed {
                restart_required: true,
                locale_changed: false,
            },
            Self::Locale => Expected::Committed {
                restart_required: false,
                locale_changed: true,
            },
            Self::InvalidRemote => Expected::Rejected(ErrorKind::InvalidConfig),
            Self::PersistenceFailure => Expected::Rejected(ErrorKind::Persistence),
        }
    }
}

/// Externally visible class of a rejected commit.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum ErrorKind {
    InvalidPatch,
    InvalidConfig,
    Persistence,
}

impl ErrorKind {
    fn of(error: &ConfigError) -> Self {
        match error {
            ConfigError::InvalidPatch(_) => Self::InvalidPatch,
            ConfigError::InvalidConfig(_) => Self::InvalidConfig,
            ConfigError::Persistence(_) => Self::Persistence,
        }
    }
}

/// Expected outcome of one scenario, independent of the commit entry.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Expected {
    Committed {
        restart_required: bool,
        locale_changed: bool,
    },
    Rejected(ErrorKind),
}

fn assert_entry_outcome(
    expected: Expected,
    outcome: &Result<ConfigUpdate, ConfigError>,
    scenario: &str,
    entry: &str,
) {
    match (expected, outcome) {
        (
            Expected::Committed {
                restart_required,
                locale_changed,
            },
            Ok(update),
        ) => assert_eq!(
            (update.result.restart_required, update.locale_changed),
            (restart_required, locale_changed),
            "{scenario} ({entry}): classification"
        ),
        (Expected::Committed { .. }, Err(error)) => {
            panic!("{scenario} ({entry}): expected a commit, got {error:?}")
        }
        (Expected::Rejected(kind), Err(error)) => {
            assert_eq!(
                ErrorKind::of(error),
                kind,
                "{scenario} ({entry}): error kind"
            );
        }
        (Expected::Rejected(kind), Ok(update)) => {
            panic!("{scenario} ({entry}): expected {kind:?}, got {update:?}")
        }
    }
}

#[tokio::test]
async fn both_entries_share_one_commit_policy() {
    for scenario in EntryScenario::ALL {
        // GIVEN two stores in the same state, one per commit entry
        let patch_dir = TempDir::new().expect("tempdir");
        let typed_dir = TempDir::new().expect("tempdir");
        let patched = scenario.store(&patch_dir);
        let typed = scenario.store(&typed_dir);
        let before = patched.snapshot();

        // WHEN the same change goes through each entry
        let patch_outcome = patched.apply_patch_and_persist(&scenario.patch()).await;
        let typed_outcome = typed
            .update_and_persist(|config| scenario.apply(config))
            .await;

        // THEN each entry matches the independently stated expectation
        assert_entry_outcome(
            scenario.expected(),
            &patch_outcome,
            scenario.name(),
            "patch",
        );
        assert_entry_outcome(
            scenario.expected(),
            &typed_outcome,
            scenario.name(),
            "typed",
        );

        // AND the entries agree with each other
        match (&patch_outcome, &typed_outcome) {
            (Ok(patch_update), Ok(typed_update)) => {
                assert_eq!(patch_update, typed_update, "{}: update", scenario.name());
            }
            (Err(patch_error), Err(typed_error)) => {
                assert_eq!(
                    ErrorKind::of(patch_error),
                    ErrorKind::of(typed_error),
                    "{}: error",
                    scenario.name()
                );
            }
            _ => panic!(
                "{}: entries diverged: patch={patch_outcome:?}, typed={typed_outcome:?}",
                scenario.name()
            ),
        }

        // AND memory holds the expected publish state
        assert_eq!(
            patched.snapshot(),
            typed.snapshot(),
            "{}: memory",
            scenario.name()
        );
        match scenario.expected() {
            Expected::Committed { .. } => {
                assert_ne!(patched.snapshot(), before, "{}: publish", scenario.name());
            }
            Expected::Rejected(_) => {
                assert_eq!(
                    patched.snapshot(),
                    before,
                    "{}: no publish",
                    scenario.name()
                );
            }
        }

        // AND the configured file holds the expected disk state
        let patch_file = scenario.config_file(&patch_dir);
        let typed_file = scenario.config_file(&typed_dir);
        match scenario.expected() {
            Expected::Committed { .. } => {
                let patch_disk =
                    std::fs::read_to_string(&patch_file).expect("patch entry should persist");
                let typed_disk =
                    std::fs::read_to_string(&typed_file).expect("typed entry should persist");
                let patch_saved: Config = serde_saphyr::from_str(&patch_disk)
                    .expect("patch disk config should parse");
                let typed_saved: Config = serde_saphyr::from_str(&typed_disk)
                    .expect("typed disk config should parse");
                assert_eq!(
                    patch_saved,
                    *patched.snapshot().current,
                    "{}: patch disk",
                    scenario.name()
                );
                assert_eq!(
                    typed_saved,
                    *typed.snapshot().current,
                    "{}: typed disk",
                    scenario.name()
                );
            }
            Expected::Rejected(_) => {
                // A directory target is rejected before any write, so only
                // the non-directory rejection has observable disk state.
                if matches!(scenario, EntryScenario::InvalidRemote) {
                    for (entry, dir) in [("patch", &patch_dir), ("typed", &typed_dir)] {
                        assert!(
                            std::fs::read_dir(dir.path())
                                .expect("tempdir")
                                .next()
                                .is_none(),
                            "{}: {entry} entry left artifacts",
                            scenario.name()
                        );
                    }
                }
            }
        }
    }
}
