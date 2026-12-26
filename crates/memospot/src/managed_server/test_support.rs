//! Shared fakes and harness builders for managed-server tests.

use crate::managed_server::{
    BoundManagedMemosServer, ManagedMemosServer, MigrationFuture, MigrationPort, PingPort,
    ProcessIdentity, ProcessPort, SpawnSpec, TerminationFuture, TerminationOutcome,
};
use crate::remote::ServerTarget;
use crate::runtime_config::{ActiveServer, RuntimeContext, RuntimePaths};
use config::{Config, Memos};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use url::Url;

#[derive(Clone)]
pub(super) struct CapturedSpawn {
    pub(super) program: String,
    pub(super) envs: HashMap<String, String>,
    pub(super) cwd: PathBuf,
    pub(super) stream_logs: bool,
}

#[derive(Default)]
pub(crate) struct FakeState {
    journal: Mutex<Vec<String>>,
    pub(super) spawn_results: Mutex<VecDeque<anyhow::Result<ProcessIdentity>>>,
    pub(super) terminated_identities: Mutex<Vec<ProcessIdentity>>,
    pub(super) terminated_expected_binaries: Mutex<Vec<Option<PathBuf>>>,
    pub(super) termination_outcome: Mutex<TerminationOutcome>,
    pub(super) kill_children_pids: Mutex<Vec<u32>>,
    pub(super) scan_results: Mutex<VecDeque<Vec<ProcessIdentity>>>,
    pub(super) specs: Mutex<Vec<CapturedSpawn>>,
    pub(super) pid_file_to_observe: Mutex<Option<PathBuf>>,
    pub(super) pid_existed_during_terminate: Mutex<Option<bool>>,
    pub(crate) config_file_to_observe: Mutex<Option<PathBuf>>,
    pub(crate) config_during_kill_children: Mutex<Option<Option<String>>>,
    pub(super) spawn_gate: Mutex<Option<Arc<std::sync::Barrier>>>,
    spawn_started: tokio::sync::Notify,
    pub(super) migrate_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    migrate_started: tokio::sync::Notify,
    pub(super) migrate_panics: Mutex<bool>,
    pub(super) kill_panics: Mutex<bool>,
    pub(super) terminate_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    terminate_started: tokio::sync::Notify,
}

impl FakeState {
    pub(crate) fn journal(&self) -> Vec<String> {
        self.journal.lock().expect("journal lock").clone()
    }

    pub(crate) fn journal_count(&self, entry: &str) -> usize {
        self.journal
            .lock()
            .expect("journal lock")
            .iter()
            .filter(|recorded| recorded.as_str() == entry)
            .count()
    }

    /// Script the outcome the next fake termination returns.
    /// Crate-visible so operation tests outside the harness
    /// module can switch the outcome mid-operation (e.g. from
    /// a readiness-gate callback) through a cloned state Arc.
    pub(crate) fn script_termination_outcome(&self, outcome: TerminationOutcome) {
        *self
            .termination_outcome
            .lock()
            .expect("termination outcome lock") = outcome;
    }

    /// Script the child pids the next fake dispatch reports, as
    /// production reports every child present at dispatch.
    pub(crate) fn script_kill_children_pids(&self, pids: Vec<u32>) {
        *self.kill_children_pids.lock().expect("kill children lock") = pids;
    }

    fn record(&self, entry: String) {
        self.journal.lock().expect("journal lock").push(entry);
    }
}

struct FakeMigrationPort {
    state: Arc<FakeState>,
}

impl MigrationPort for FakeMigrationPort {
    fn migrate<'a>(
        &'a self,
        _config: &'a Config,
        _paths: &'a RuntimePaths,
    ) -> MigrationFuture<'a> {
        self.state.record("migrate".into());
        let migrate_gate = self
            .state
            .migrate_gate
            .lock()
            .expect("migrate gate lock")
            .clone();
        let migrate_panics = *self
            .state
            .migrate_panics
            .lock()
            .expect("migrate panic lock");
        let state_ = self.state.clone();
        Box::pin(async move {
            state_.migrate_started.notify_one();
            if let Some(gate) = migrate_gate {
                gate.wait().await;
            }
            if migrate_panics {
                panic!("migration failed");
            }
            Ok(())
        })
    }
}

struct FakeProcessPort {
    state: Arc<FakeState>,
}

impl ProcessPort for FakeProcessPort {
    fn spawn(&self, spec: &SpawnSpec) -> anyhow::Result<ProcessIdentity> {
        self.state.record("spawn".into());
        self.state.spawn_started.notify_one();
        self.state
            .specs
            .lock()
            .expect("specs lock")
            .push(CapturedSpawn {
                program: spec.program.clone(),
                envs: spec.envs.clone(),
                cwd: spec.cwd.clone(),
                stream_logs: spec.stream_logs,
            });
        let spawn_gate = self
            .state
            .spawn_gate
            .lock()
            .expect("spawn gate lock")
            .clone();
        if let Some(gate) = spawn_gate {
            gate.wait();
        }
        self.state
            .spawn_results
            .lock()
            .expect("spawn results lock")
            .pop_front()
            .unwrap_or(Ok(spawned_identity(4242)))
    }

    fn kill_children(&self) -> Vec<u32> {
        if *self.state.kill_panics.lock().expect("kill panic lock") {
            panic!("kill children failed");
        }
        self.state.record("kill_children".into());
        if let Some(path) = self
            .state
            .config_file_to_observe
            .lock()
            .expect("observe lock")
            .clone()
        {
            *self
                .state
                .config_during_kill_children
                .lock()
                .expect("witness lock") = Some(std::fs::read_to_string(&path).ok());
        }
        self.state
            .kill_children_pids
            .lock()
            .expect("kill children lock")
            .clone()
    }

    fn terminate_pid(
        &self,
        identity: ProcessIdentity,
        expected_binary: Option<&Path>,
    ) -> TerminationFuture<'_> {
        self.state.record(format!("terminate_pid:{}", identity.pid));
        self.state.terminate_started.notify_one();
        self.state
            .terminated_identities
            .lock()
            .expect("terminated lock")
            .push(identity);
        self.state
            .terminated_expected_binaries
            .lock()
            .expect("expected binaries lock")
            .push(expected_binary.map(Path::to_path_buf));
        let outcome = self
            .state
            .termination_outcome
            .lock()
            .expect("termination outcome lock")
            .clone();
        if let Some(path) = self
            .state
            .pid_file_to_observe
            .lock()
            .expect("observe lock")
            .clone()
        {
            *self
                .state
                .pid_existed_during_terminate
                .lock()
                .expect("observed lock") = Some(path.exists());
        }
        let terminate_gate = self
            .state
            .terminate_gate
            .lock()
            .expect("terminate gate lock")
            .clone();
        Box::pin(async move {
            if let Some(gate) = terminate_gate {
                gate.wait().await;
            }
            outcome
        })
    }

    fn find_by_executable(&self, expected: &Path) -> Option<Vec<ProcessIdentity>> {
        self.state
            .record(format!("find_by_executable:{}", expected.display()));
        Some(
            self.state
                .scan_results
                .lock()
                .expect("scan results lock")
                .pop_front()
                .unwrap_or_default(),
        )
    }
}

struct FakePingPort {
    state: Arc<FakeState>,
    answer: bool,
}

impl PingPort for FakePingPort {
    fn ping<'a>(
        &'a self,
        url: &'a Url,
        timeout_millis: u64,
        _user_agent: &'a str,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        self.state.record(format!("ping:{url}:{timeout_millis}"));
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

pub(crate) struct Harness {
    pub(crate) state: Arc<FakeState>,
    data_dir: PathBuf,
    pub(crate) pid_file: PathBuf,
    pub(super) working_dir: PathBuf,
    pub(super) memos_bin: PathBuf,
}

impl Harness {
    /// Script the outcome the next fake termination returns.
    ///
    /// Crate-visible so operation tests outside this module can
    /// drive survivor/refused stop outcomes through the fake
    /// process port.
    pub(crate) fn script_termination_outcome(&self, outcome: TerminationOutcome) {
        *self
            .state
            .termination_outcome
            .lock()
            .expect("termination outcome lock") = outcome;
    }

    /// Script the child pids the next fake dispatch reports.
    pub(crate) fn script_kill_children_pids(&self, pids: Vec<u32>) {
        self.state.script_kill_children_pids(pids);
    }

    /// Script the process sets successive executable scans return.
    pub(crate) fn script_scan_results(&self, results: Vec<Vec<ProcessIdentity>>) {
        *self.state.scan_results.lock().expect("scan results lock") =
            results.into_iter().collect();
    }
}

/// Deterministic identity a fake spawn reports for `pid`.
pub(crate) fn spawned_identity(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        start_time: Some(1_700_000_000),
    }
}

pub(crate) fn harness(dir: &TempDir) -> Harness {
    let root = dir.path();
    let data_dir = root.join("memospot-data");
    let working_dir = root.join("working");
    std::fs::create_dir_all(&data_dir).expect("data dir");
    std::fs::create_dir_all(working_dir.join("dist")).expect("working dir");
    let memos_bin = root.join("memos-bin");
    std::fs::write(&memos_bin, b"fake").expect("binary stub");
    Harness {
        state: Arc::default(),
        pid_file: data_dir.join("memos.pid"),
        data_dir,
        working_dir,
        memos_bin,
    }
}

/// Wait for the next migration attempt to start. Bounded so a missing
/// attempt fails the test instead of hanging it.
pub(super) async fn wait_for_migration_start(harness_: &Harness) {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        harness_.state.migrate_started.notified(),
    )
    .await
    .expect("migration should start within the timeout");
}

/// Wait for the next spawn attempt to start. Bounded so a missing
/// attempt fails the test instead of hanging it.
pub(super) async fn wait_for_spawn_start(harness_: &Harness) {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        harness_.state.spawn_started.notified(),
    )
    .await
    .expect("spawn should start within the timeout");
}

/// Wait for the next termination attempt to start. Bounded so a missing
/// attempt fails the test instead of hanging it.
pub(super) async fn wait_for_terminate_start(harness_: &Harness) {
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        harness_.state.terminate_started.notified(),
    )
    .await
    .expect("termination should start within the timeout");
}

/// Poll `future` exactly once and return that poll's result.
pub(super) async fn poll_once<F: Future>(
    mut future: Pin<&mut F>,
) -> std::task::Poll<F::Output> {
    std::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx))).await
}

pub(crate) fn managed_target() -> ServerTarget {
    ServerTarget::Managed {
        url: "http://localhost:5230/".into(),
    }
}

pub(crate) fn runtime_for(
    dir: &TempDir,
    harness_: &Harness,
    target: ServerTarget,
    memos: Memos,
) -> RuntimeContext {
    let root = dir.path();
    RuntimeContext {
        paths: RuntimePaths {
            memos_bin: harness_.memos_bin.clone(),
            memos_data: root.join("memos-data"),
            memospot_data: harness_.data_dir.clone(),
            memos_db_file: root.join("memos.db"),
            memospot_config_file: root.join("memospot.yaml"),
            memospot_cwd: root.join("cwd"),
        },
        active_server: ActiveServer {
            target,
            user_agent: "test".into(),
        },
        memos,
    }
}

pub(super) fn unbound(harness_: &Harness, ping_answer: bool) -> ManagedMemosServer {
    ManagedMemosServer::with_ports(
        harness_.data_dir.clone(),
        Arc::new(FakeMigrationPort {
            state: harness_.state.clone(),
        }),
        Arc::new(FakeProcessPort {
            state: harness_.state.clone(),
        }),
        Arc::new(FakePingPort {
            state: harness_.state.clone(),
            answer: ping_answer,
        }),
    )
}

pub(crate) fn bound(
    dir: &TempDir,
    harness_: &Harness,
    target: ServerTarget,
    memos: Memos,
    ping_answer: bool,
) -> BoundManagedMemosServer {
    ManagedMemosServer::with_ports(
        harness_.data_dir.clone(),
        Arc::new(FakeMigrationPort {
            state: harness_.state.clone(),
        }),
        Arc::new(FakeProcessPort {
            state: harness_.state.clone(),
        }),
        Arc::new(FakePingPort {
            state: harness_.state.clone(),
            answer: ping_answer,
        }),
    )
    .bind(std::sync::Arc::new(std::sync::RwLock::new(runtime_for(
        dir, harness_, target, memos,
    ))))
}

pub(super) fn previous_memos() -> Memos {
    Memos {
        port: Some(5230),
        ..Memos::default()
    }
}
