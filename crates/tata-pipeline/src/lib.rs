//! TATA's grading pipeline.
//!
//! Four stages run per assignment — [`Stage::Fetch`], [`Stage::Convert`],
//! [`Stage::Grade`], [`Stage::Score`] — each incremental (unchanged students
//! are skipped via input hashes in the store), cancellable between students,
//! and observable through [`Event`]s that the desktop app and the CLI render.
//!
//! Files per assignment folder:
//! `raw/<student>/…` (fetch) → `processed/<student>.md` and
//! `screenshots/<student>/…` (convert) → grades in the store (grade) →
//! `scored/<student>.<md|txt|html>` (score).

mod convert;
mod fetch;
mod grade;
pub mod hooks;
mod quiz;
mod score;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub use convert::ConvertRecord;
pub use grade::{Adopted, GradeRecord, load_grades};
pub use score::{StudentScore, score_student};
use tata_core::{
    hash::FileDigests,
    provider::Provider,
    store::{Source, Store, StoreError},
    workspace::{Assignment, Workspace, WorkspaceError},
};
use tokio_util::sync::CancellationToken;

/// Pipeline stages, in order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Stage {
    Fetch,
    Convert,
    Grade,
    Score,
}

impl Stage {
    pub const ALL: [Self; 4] = [Self::Fetch, Self::Convert, Self::Grade, Self::Score];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::Convert => "Convert",
            Self::Grade => "Grade",
            Self::Score => "Score",
        }
    }
}

/// What happened to one student in a stage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemStatus {
    /// Work was done; `detail` is a short note (e.g. a score).
    Done {
        detail: Option<String>,
    },
    /// Inputs unchanged since the last run; nothing to do.
    Cached,
    /// Not applicable (e.g. no submission).
    Skipped(String),
    Failed(String),
}

/// Which students a grade run covers, and which it redoes regardless of the
/// cached input hash.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GradeScope {
    /// Re-grade every student, cached or not.
    pub force: bool,
    /// Re-grade only these students (never cached); empty means everyone.
    pub students: Vec<u64>,
    /// Grade only students without a successful grade yet (first-time
    /// grading), whatever their input hashes say.
    pub unscored: bool,
}

/// Progress reported while a stage runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    StageStarted {
        stage: Stage,
        total: usize,
    },
    Item {
        stage: Stage,
        student_id: u64,
        status: ItemStatus,
    },
    /// Something the TA should know that is not tied to one student.
    Notice {
        stage: Stage,
        message: String,
    },
    StageFinished {
        stage: Stage,
        summary: Summary,
    },
}

/// Counts for a finished stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    pub done: usize,
    pub cached: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
}

impl Summary {
    const fn count(&mut self, status: &ItemStatus) {
        match status {
            ItemStatus::Done { .. } => self.done += 1,
            ItemStatus::Cached => self.cached += 1,
            ItemStatus::Skipped(_) => self.skipped += 1,
            ItemStatus::Failed(_) => self.failed += 1,
        }
    }
}

/// Receives [`Event`]s; called from worker tasks.
pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// Where a secret was found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecretSource {
    /// The operating system's keyring.
    Keyring,
    /// An environment variable (including a workspace `.env` the CLI loads).
    Environment,
    /// Saved in the keyring, which is locked: it cannot be read until someone
    /// unlocks the keyring.
    LockedKeyring,
}

impl SecretSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keyring => "keyring",
            Self::Environment => "environment",
            Self::LockedKeyring => "locked keyring",
        }
    }

    /// Whether the secret can be used now.
    #[must_use]
    pub const fn readable(self) -> bool {
        !matches!(self, Self::LockedKeyring)
    }
}

/// What to do about a locked keyring, for messages.
pub const KEYRING_LOCKED: &str = "the system keyring is locked: unlock it (log in to your desktop \
                                  session, or open your keyring manager) and try again, or set \
                                  the secret in the environment or the workspace .env instead";

/// Why there is no Canvas token, for errors: a locked keyring, or else
/// `none_saved`.
#[must_use]
pub fn missing_canvas_token(secrets: &dyn Secrets, none_saved: &str) -> String {
    if secrets.canvas_token_source() == Some(SecretSource::LockedKeyring) {
        format!("the Canvas access token is saved, but {KEYRING_LOCKED}")
    } else {
        none_saved.to_owned()
    }
}

/// Where secrets come from (OS keyring in the app, environment in the CLI).
pub trait Secrets: Send + Sync {
    fn canvas_token(&self) -> Option<String>;
    /// API key for `provider`, if it needs one.
    fn provider_key(&self, provider: &Provider) -> Option<String>;

    /// Where the Canvas token comes from, or `None` when there is none.
    /// Sources that only read the environment can keep this default.
    fn canvas_token_source(&self) -> Option<SecretSource> {
        self.canvas_token().map(|_| SecretSource::Environment)
    }

    /// Where `provider`'s key comes from, or `None` when there is none.
    fn provider_key_source(&self, provider: &Provider) -> Option<SecretSource> {
        self.provider_key(provider)
            .map(|_| SecretSource::Environment)
    }
}

/// Secrets from environment variables: `CANVAS_ACCESS_TOKEN`, and for each
/// provider either its `${VAR}` placeholder or `TATA_<NAME>_API_KEY`.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnvSecrets;

impl Secrets for EnvSecrets {
    fn canvas_token(&self) -> Option<String> {
        std::env::var("CANVAS_ACCESS_TOKEN")
            .ok()
            .filter(|t| !t.is_empty())
    }

    fn provider_key(&self, provider: &Provider) -> Option<String> {
        let var = format!(
            "TATA_{}_API_KEY",
            provider
                .name
                .to_uppercase()
                .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
        );
        std::env::var(var)
            .ok()
            .or_else(|| provider.resolved_api_key(|name| std::env::var(name).ok()))
            .filter(|k| !k.is_empty())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Canvas(#[from] tata_canvas::fetch::FetchError),
    #[error(transparent)]
    Hook(#[from] hooks::HookError),
    #[error("choose a {} before grading", .0.join(" and a "))]
    NotReady(Vec<&'static str>),
    #[error("Canvas is not set up: {0}")]
    CanvasSetup(String),
    #[error("student {0} has no converted submission; run fetch and convert first")]
    NoSubmission(u64),
    #[error(transparent)]
    Grader(#[from] tata_llm::GradeError),
    #[error("the reference answer could not be read: {0}")]
    Reference(String),
    #[error("cannot write {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub(crate) fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> PipelineError + '_ {
    move |source| PipelineError::Io {
        path: path.to_owned(),
        source,
    }
}

/// Shared handles for running stages.
#[derive(Clone)]
pub struct Pipeline {
    pub workspace: Workspace,
    pub store: Arc<Store>,
    pub digests: Arc<FileDigests>,
    pub secrets: Arc<dyn Secrets>,
    /// Front end this pipeline acts for; recorded on changes and run locks.
    pub source: Source,
}

/// Releases an assignment's run lock when dropped, even after an error.
struct LockGuard {
    store: Arc<Store>,
    assignment_id: u64,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.heartbeat.abort();
        let _ = self
            .store
            .unlock_run(self.assignment_id, std::process::id());
    }
}

impl Pipeline {
    /// Opens the workspace's state database for the front end `source`.
    pub fn open(
        workspace: Workspace,
        secrets: Arc<dyn Secrets>,
        source: Source,
    ) -> Result<Self, PipelineError> {
        let store = Store::open(&workspace.state_dir().join("state.db"))?;
        Ok(Self {
            workspace,
            store: Arc::new(store),
            digests: Arc::new(FileDigests::new()),
            secrets,
            source,
        })
    }

    /// Takes the assignment's run lock for this process (refused while
    /// another front end runs it) and keeps it alive until the guard drops.
    fn lock(&self, assignment_id: u64) -> Result<LockGuard, PipelineError> {
        let pid = std::process::id();
        self.store.lock_run(assignment_id, self.source, pid)?;
        let store = Arc::clone(&self.store);
        let heartbeat = tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(20));
            loop {
                tick.tick().await;
                let _ = store.heartbeat_run(assignment_id, pid);
            }
        });
        Ok(LockGuard {
            store: Arc::clone(&self.store),
            assignment_id,
            heartbeat,
        })
    }

    /// Runs one stage for an assignment.
    pub async fn run(
        &self,
        stage: Stage,
        assignment: &Assignment,
        cancel: &CancellationToken,
        sink: &Sink,
    ) -> Result<Summary, PipelineError> {
        let _lock = self.lock(assignment.id)?;
        self.run_unlocked(stage, assignment, GradeScope::default(), cancel, sink)
            .await
    }

    async fn run_unlocked(
        &self,
        stage: Stage,
        assignment: &Assignment,
        grade: GradeScope,
        cancel: &CancellationToken,
        sink: &Sink,
    ) -> Result<Summary, PipelineError> {
        match stage {
            Stage::Fetch => fetch::run(self, assignment, cancel, sink).await,
            Stage::Convert => convert::run(self, assignment, cancel, sink).await,
            Stage::Grade => grade::run(self, assignment, grade, cancel, sink).await,
            Stage::Score => score::run(self, assignment, cancel, sink).await,
        }
    }

    /// Runs `stages` in order, stopping at the first error or cancellation.
    /// Takes grades made elsewhere as current (see [`Adopted`]).
    pub fn adopt_grades(
        &self,
        assignment: &Assignment,
        grades: impl IntoIterator<Item = (u64, tata_core::score::GradeResponse)>,
    ) -> Result<Adopted, PipelineError> {
        grade::adopt(self, assignment, grades)
    }

    pub async fn run_stages(
        &self,
        stages: &[Stage],
        assignment: &Assignment,
        cancel: &CancellationToken,
        sink: &Sink,
    ) -> Result<Vec<(Stage, Summary)>, PipelineError> {
        self.run_stages_with(stages, assignment, GradeScope::default(), cancel, sink)
            .await
    }

    /// [`Self::run_stages`] with grades forced or narrowed (see
    /// [`GradeScope`]).
    pub async fn run_stages_with(
        &self,
        stages: &[Stage],
        assignment: &Assignment,
        grade: GradeScope,
        cancel: &CancellationToken,
        sink: &Sink,
    ) -> Result<Vec<(Stage, Summary)>, PipelineError> {
        let _lock = self.lock(assignment.id)?;
        let mut out = Vec::new();
        for &stage in stages {
            let summary = self
                .run_unlocked(stage, assignment, grade.clone(), cancel, sink)
                .await?;
            out.push((stage, summary));
            if summary.cancelled {
                break;
            }
        }
        Ok(out)
    }
}

/// Numeric student folders under `dir` (e.g. `raw/<id>/`), sorted by id.
pub(crate) fn student_dirs(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut out: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, e.path())))
        .collect();
    out.sort();
    out
}

/// `processed/<id>.md` files, sorted by id.
pub(crate) fn processed_files(assignment: &Assignment) -> Vec<(u64, PathBuf)> {
    let mut out: Vec<(u64, PathBuf)> = std::fs::read_dir(assignment.processed_dir())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .filter_map(|p| Some((p.file_stem()?.to_str()?.parse().ok()?, p)))
        .collect();
    out.sort();
    out
}

/// Writes a file atomically, creating parent folders.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), PipelineError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    let tmp = path.with_extension("tmp~");
    std::fs::write(&tmp, contents).map_err(io_err(&tmp))?;
    std::fs::rename(&tmp, path).map_err(io_err(path))
}

/// Emits an item event and counts it.
pub(crate) fn report(
    sink: &Sink,
    summary: &mut Summary,
    stage: Stage,
    student_id: u64,
    status: ItemStatus,
) {
    summary.count(&status);
    sink(Event::Item {
        stage,
        student_id,
        status,
    });
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    /// A keyring that holds a Canvas token it cannot read.
    struct Locked;

    impl Secrets for Locked {
        fn canvas_token(&self) -> Option<String> {
            None
        }

        fn provider_key(&self, _: &Provider) -> Option<String> {
            None
        }

        fn canvas_token_source(&self) -> Option<SecretSource> {
            Some(SecretSource::LockedKeyring)
        }
    }

    #[test]
    fn a_locked_keyring_is_not_reported_as_a_missing_token() {
        let locked = missing_canvas_token(&Locked, "add your Canvas access token");
        assert!(locked.contains("keyring is locked"), "{locked}");
        assert_eq!(
            missing_canvas_token(&EnvSecrets, "add your Canvas access token"),
            "add your Canvas access token"
        );
    }
}
