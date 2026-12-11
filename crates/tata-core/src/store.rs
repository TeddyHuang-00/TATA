//! Machine state in one SQLite database (`.tata/state.db`).
//!
//! Holds what the pipeline learns and produces: the roster, submission
//! metadata, per-stage results keyed by input hash (so unchanged work is
//! skipped), and the TA's manual grade overrides. Human-edited configuration
//! stays in TOML files.

use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};
use rusqlite_migration::{M, Migrations};
use serde::{Serialize, de::DeserializeOwned};

/// Schema history. Append new migrations; never edit old ones.
const MIGRATIONS: &[M<'static>] = &[
    M::up(
        "
    CREATE TABLE students (
        course_id     INTEGER NOT NULL,
        student_id    INTEGER NOT NULL,
        name          TEXT    NOT NULL,
        sortable_name TEXT    NOT NULL DEFAULT '',
        alias         TEXT,
        PRIMARY KEY (course_id, student_id)
    ) STRICT;

    CREATE TABLE submissions (
        assignment_id  INTEGER NOT NULL,
        student_id     INTEGER NOT NULL,
        submitted_at   TEXT,
        late           INTEGER NOT NULL DEFAULT 0,
        missing        INTEGER NOT NULL DEFAULT 0,
        workflow_state TEXT    NOT NULL DEFAULT '',
        attempt        INTEGER,
        PRIMARY KEY (assignment_id, student_id)
    ) STRICT;

    CREATE TABLE stage_results (
        assignment_id INTEGER NOT NULL,
        student_id    INTEGER NOT NULL,
        stage         TEXT    NOT NULL,
        input_hash    TEXT    NOT NULL,
        ok            INTEGER NOT NULL,
        output        TEXT,
        error         TEXT,
        updated_at    INTEGER NOT NULL,
        PRIMARY KEY (assignment_id, student_id, stage)
    ) STRICT;

    CREATE TABLE grade_overrides (
        assignment_id INTEGER NOT NULL,
        student_id    INTEGER NOT NULL,
        criterion     TEXT    NOT NULL,
        rating        TEXT,
        feedback      TEXT,
        updated_at    INTEGER NOT NULL,
        PRIMARY KEY (assignment_id, student_id, criterion)
    ) STRICT;
    ",
    ),
    M::up(
        "
    ALTER TABLE grade_overrides ADD COLUMN source TEXT NOT NULL DEFAULT 'gui';

    CREATE TABLE run_locks (
        assignment_id INTEGER PRIMARY KEY,
        source        TEXT    NOT NULL,
        pid           INTEGER NOT NULL,
        acquired_at   INTEGER NOT NULL,
        heartbeat     INTEGER NOT NULL
    ) STRICT;
    ",
    ),
    M::up(
        "
    CREATE TABLE similarity_pairs (
        assignment_id INTEGER NOT NULL,
        student_a     INTEGER NOT NULL,
        student_b     INTEGER NOT NULL,
        score         REAL    NOT NULL,
        code_a        REAL,
        code_b        REAL,
        text_a        REAL,
        text_b        REAL,
        PRIMARY KEY (assignment_id, student_a, student_b)
    ) STRICT;

    CREATE TABLE similarity_runs (
        assignment_id INTEGER PRIMARY KEY,
        students      INTEGER NOT NULL,
        computed_at   INTEGER NOT NULL
    ) STRICT;
    ",
    ),
    M::up(
        "
    ALTER TABLE submissions ADD COLUMN late_policy_status TEXT;
    ALTER TABLE submissions ADD COLUMN excused INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE submissions ADD COLUMN seconds_late INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE submissions ADD COLUMN points_deducted REAL NOT NULL DEFAULT 0;
    ",
    ),
    M::up(
        "
    CREATE TABLE reviews (
        assignment_id INTEGER NOT NULL,
        student_id    INTEGER NOT NULL,
        source        TEXT    NOT NULL,
        reviewed_at   INTEGER NOT NULL,
        PRIMARY KEY (assignment_id, student_id)
    ) STRICT;
    ",
    ),
];

/// Similarity of two students' submissions to one assignment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimilarityPair {
    pub student_a: u64,
    pub student_b: u64,
    /// Headline similarity, 0–1.
    pub score: f64,
    /// Share of each side's code / prose found in the other, when judged.
    pub code: Option<(f64, f64)>,
    pub text: Option<(f64, f64)>,
}

/// A lock whose holder has not sent a heartbeat for this long is abandoned
/// (the process crashed) and may be taken over.
pub const RUN_LOCK_STALE_SECS: i64 = 90;

/// Which front end made a change. Records the channel only, never a person.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, Hash, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Gui,
    Cli,
    Mcp,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gui => "gui",
            Self::Cli => "cli",
            Self::Mcp => "mcp",
        }
    }

    /// Unknown values (from a newer version) read as `Gui`, the original
    /// default.
    pub fn parse(s: &str) -> Self {
        match s {
            "cli" => Self::Cli,
            "mcp" => Self::Mcp,
            _ => Self::Gui,
        }
    }

    /// Short human label, e.g. for "edited via MCP".
    pub const fn label(self) -> &'static str {
        match self {
            Self::Gui => "app",
            Self::Cli => "CLI",
            Self::Mcp => "MCP",
        }
    }
}

/// Who currently runs an assignment's pipeline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunLock {
    pub source: Source,
    pub pid: u32,
    /// Unix seconds.
    pub acquired_at: i64,
    pub heartbeat: i64,
}

/// Pipeline stages whose per-student results are cached.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Stage {
    Fetch,
    Convert,
    Grade,
    Embed,
}

impl Stage {
    pub const ALL: [Self; 4] = [Self::Fetch, Self::Convert, Self::Grade, Self::Embed];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fetch => "fetch",
            Self::Convert => "convert",
            Self::Grade => "grade",
            Self::Embed => "embed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stage| stage.as_str() == s)
    }
}

/// A student in a course roster.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Student {
    pub id: u64,
    pub name: String,
    pub sortable_name: String,
    /// TA-chosen display name, if any.
    pub alias: Option<String>,
}

impl Student {
    /// The name to show: the alias when set, otherwise the Canvas name.
    pub fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// Canvas metadata about one submission.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Submission {
    pub student_id: u64,
    /// RFC 3339 timestamp, absent if never submitted.
    pub submitted_at: Option<String>,
    pub late: bool,
    pub missing: bool,
    pub workflow_state: String,
    pub attempt: Option<u32>,
    /// `missing`, `late`, `none`, or `extended` as set in `SpeedGrader`.
    pub late_policy_status: Option<String>,
    pub excused: bool,
    /// Seconds Canvas counts the submission as late.
    pub seconds_late: i64,
    /// Points Canvas deducts for lateness.
    pub points_deducted: f64,
}

/// A stored stage result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StageResult {
    pub student_id: u64,
    pub stage: Stage,
    pub input_hash: String,
    /// `Ok(output JSON)` or `Err(message)`.
    pub outcome: Result<serde_json::Value, String>,
    /// Unix seconds.
    pub updated_at: i64,
}

/// A TA's correction to one criterion of a graded submission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GradeOverride {
    pub criterion: String,
    /// Replacement rating label, if changed.
    pub rating: Option<String>,
    /// Replacement feedback, if changed.
    pub feedback: Option<String>,
    /// Front end that made the change.
    pub source: Source,
    /// Unix seconds of the last change (set by the store; ignored on write).
    pub updated_at: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("database migration failed: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("stored JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{} is already running this assignment (since {}); wait for it or stop it there", .0.source.label(), .0.acquired_at)]
    Locked(RunLock),
    #[error("cannot create {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
}

/// Handle to the state database. Cheap to share behind an `Arc`.
pub struct Store {
    conn: Mutex<Connection>,
}

#[expect(
    clippy::significant_drop_tightening,
    reason = "statements and rows borrow the connection guard until the result is collected"
)]
impl Store {
    /// Opens (creating and migrating if needed) the database at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| StoreError::Io {
                path: parent.to_owned(),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::init(conn)
    }

    /// A private in-memory database, for tests and previews.
    pub fn in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        Migrations::from_slice(MIGRATIONS).to_latest(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock cannot leave SQLite inconsistent
        // (each call is one statement or one transaction), so keep going.
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ----- roster -----

    /// Inserts or updates students; existing aliases are kept.
    pub fn upsert_students(&self, course_id: u64, students: &[Student]) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO students (course_id, student_id, name, sortable_name)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (course_id, student_id)
                 DO UPDATE SET name = excluded.name, sortable_name = excluded.sortable_name",
            )?;
            for s in students {
                stmt.execute(params![
                    sql_id(course_id),
                    sql_id(s.id),
                    s.name,
                    s.sortable_name
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Sets (or clears, with `None`) a student's display alias.
    pub fn set_alias(
        &self,
        course_id: u64,
        student_id: u64,
        alias: Option<&str>,
    ) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE students SET alias = ?3 WHERE course_id = ?1 AND student_id = ?2",
            params![sql_id(course_id), sql_id(student_id), alias],
        )?;
        Ok(())
    }

    /// The course roster, sorted by sortable name.
    pub fn students(&self, course_id: u64) -> Result<Vec<Student>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT student_id, name, sortable_name, alias FROM students
             WHERE course_id = ?1 ORDER BY sortable_name, name, student_id",
        )?;
        let rows = stmt.query_map([sql_id(course_id)], |row| {
            Ok(Student {
                id: from_sql_id(row.get(0)?),
                name: row.get(1)?,
                sortable_name: row.get(2)?,
                alias: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ----- submissions -----

    pub fn upsert_submissions(
        &self,
        assignment_id: u64,
        submissions: &[Submission],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO submissions
                   (assignment_id, student_id, submitted_at, late, missing, workflow_state, attempt,
                    late_policy_status, excused, seconds_late, points_deducted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT (assignment_id, student_id) DO UPDATE SET
                   submitted_at = excluded.submitted_at, late = excluded.late,
                   missing = excluded.missing, workflow_state = excluded.workflow_state,
                   attempt = excluded.attempt,
                   late_policy_status = excluded.late_policy_status,
                   excused = excluded.excused, seconds_late = excluded.seconds_late,
                   points_deducted = excluded.points_deducted",
            )?;
            for s in submissions {
                stmt.execute(params![
                    sql_id(assignment_id),
                    sql_id(s.student_id),
                    s.submitted_at,
                    s.late,
                    s.missing,
                    s.workflow_state,
                    s.attempt,
                    s.late_policy_status,
                    s.excused,
                    s.seconds_late,
                    s.points_deducted
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn submissions(&self, assignment_id: u64) -> Result<Vec<Submission>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT student_id, submitted_at, late, missing, workflow_state, attempt,
                    late_policy_status, excused, seconds_late, points_deducted
             FROM submissions WHERE assignment_id = ?1 ORDER BY student_id",
        )?;
        let rows = stmt.query_map([sql_id(assignment_id)], |row| {
            Ok(Submission {
                student_id: from_sql_id(row.get(0)?),
                submitted_at: row.get(1)?,
                late: row.get(2)?,
                missing: row.get(3)?,
                workflow_state: row.get(4)?,
                attempt: row.get(5)?,
                late_policy_status: row.get(6)?,
                excused: row.get(7)?,
                seconds_late: row.get(8)?,
                points_deducted: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ----- stage results -----

    /// The cached output of `stage` for a student, only if it succeeded with
    /// exactly `input_hash`. A miss means the stage must (re)run.
    pub fn cached<T: DeserializeOwned>(
        &self,
        assignment_id: u64,
        student_id: u64,
        stage: Stage,
        input_hash: &str,
    ) -> Result<Option<T>, StoreError> {
        let output: Option<String> = self
            .conn()
            .query_row(
                "SELECT output FROM stage_results
                 WHERE assignment_id = ?1 AND student_id = ?2 AND stage = ?3
                   AND input_hash = ?4 AND ok = 1",
                params![
                    sql_id(assignment_id),
                    sql_id(student_id),
                    stage.as_str(),
                    input_hash
                ],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        output
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(Into::into)
    }

    /// Records a successful stage run.
    pub fn record_ok<T: Serialize>(
        &self,
        assignment_id: u64,
        student_id: u64,
        stage: Stage,
        input_hash: &str,
        output: &T,
    ) -> Result<(), StoreError> {
        let json = serde_json::to_string(output)?;
        self.record(assignment_id, student_id, stage, input_hash, Ok(&json))
    }

    /// Records a failed stage run; the error is shown next to the student.
    pub fn record_error(
        &self,
        assignment_id: u64,
        student_id: u64,
        stage: Stage,
        input_hash: &str,
        message: &str,
    ) -> Result<(), StoreError> {
        self.record(assignment_id, student_id, stage, input_hash, Err(message))
    }

    fn record(
        &self,
        assignment_id: u64,
        student_id: u64,
        stage: Stage,
        input_hash: &str,
        outcome: Result<&str, &str>,
    ) -> Result<(), StoreError> {
        let (ok, output, error) = match outcome {
            Ok(json) => (true, Some(json), None),
            Err(message) => (false, None, Some(message)),
        };
        self.conn().execute(
            "INSERT INTO stage_results
               (assignment_id, student_id, stage, input_hash, ok, output, error, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (assignment_id, student_id, stage) DO UPDATE SET
               input_hash = excluded.input_hash, ok = excluded.ok, output = excluded.output,
               error = excluded.error, updated_at = excluded.updated_at",
            params![
                sql_id(assignment_id),
                sql_id(student_id),
                stage.as_str(),
                input_hash,
                ok,
                output,
                error,
                now()
            ],
        )?;
        Ok(())
    }

    /// Every stored result of `stage` for an assignment (fresh or stale).
    pub fn stage_results(
        &self,
        assignment_id: u64,
        stage: Stage,
    ) -> Result<Vec<StageResult>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT student_id, stage, input_hash, ok, output, error, updated_at
             FROM stage_results WHERE assignment_id = ?1 AND stage = ?2 ORDER BY student_id",
        )?;
        let rows = stmt.query_map(params![sql_id(assignment_id), stage.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (student_id, stage_name, input_hash, ok, output, error, updated_at) = row?;
            let outcome = if ok {
                Ok(serde_json::from_str(output.as_deref().unwrap_or("null"))?)
            } else {
                Err(error.unwrap_or_default())
            };
            out.push(StageResult {
                student_id: from_sql_id(student_id),
                stage: Stage::parse(&stage_name).unwrap_or(stage),
                input_hash,
                outcome,
                updated_at,
            });
        }
        Ok(out)
    }

    /// Forgets results of `stage` so it reruns (all students when `student_id`
    /// is `None`).
    pub fn invalidate(
        &self,
        assignment_id: u64,
        stage: Stage,
        student_id: Option<u64>,
    ) -> Result<usize, StoreError> {
        let conn = self.conn();
        let n = match student_id {
            Some(student) => conn.execute(
                "DELETE FROM stage_results WHERE assignment_id = ?1 AND stage = ?2 AND student_id = ?3",
                params![sql_id(assignment_id), stage.as_str(), sql_id(student)],
            )?,
            None => conn.execute(
                "DELETE FROM stage_results WHERE assignment_id = ?1 AND stage = ?2",
                params![sql_id(assignment_id), stage.as_str()],
            )?,
        };
        Ok(n)
    }

    // ----- overrides -----

    /// Saves a TA correction for one criterion. Passing neither a rating nor
    /// feedback removes the override.
    pub fn set_override(
        &self,
        assignment_id: u64,
        student_id: u64,
        value: &GradeOverride,
    ) -> Result<(), StoreError> {
        let conn = self.conn();
        if value.rating.is_none() && value.feedback.is_none() {
            conn.execute(
                "DELETE FROM grade_overrides
                 WHERE assignment_id = ?1 AND student_id = ?2 AND criterion = ?3",
                params![sql_id(assignment_id), sql_id(student_id), value.criterion],
            )?;
            return Ok(());
        }
        conn.execute(
            "INSERT INTO grade_overrides
               (assignment_id, student_id, criterion, rating, feedback, updated_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (assignment_id, student_id, criterion) DO UPDATE SET
               rating = excluded.rating, feedback = excluded.feedback,
               updated_at = excluded.updated_at, source = excluded.source",
            params![
                sql_id(assignment_id),
                sql_id(student_id),
                value.criterion,
                value.rating,
                value.feedback,
                now(),
                value.source.as_str()
            ],
        )?;
        Ok(())
    }

    /// A student's overrides, by criterion slug.
    pub fn overrides(
        &self,
        assignment_id: u64,
        student_id: u64,
    ) -> Result<Vec<GradeOverride>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT criterion, rating, feedback, source, updated_at FROM grade_overrides
             WHERE assignment_id = ?1 AND student_id = ?2 ORDER BY criterion",
        )?;
        let rows = stmt.query_map(params![sql_id(assignment_id), sql_id(student_id)], |row| {
            Ok(GradeOverride {
                criterion: row.get(0)?,
                rating: row.get(1)?,
                feedback: row.get(2)?,
                source: Source::parse(&row.get::<_, String>(3)?),
                updated_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ----- reviews -----

    /// Marks a student's grade as looked at by the TA, or (with `None`) not.
    pub fn set_reviewed(
        &self,
        assignment_id: u64,
        student_id: u64,
        source: Option<Source>,
    ) -> Result<(), StoreError> {
        let conn = self.conn();
        let ids = [sql_id(assignment_id), sql_id(student_id)];
        match source {
            Some(source) => conn.execute(
                "INSERT OR REPLACE INTO reviews (assignment_id, student_id, source, reviewed_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![ids[0], ids[1], source.as_str(), now()],
            )?,
            None => conn.execute(
                "DELETE FROM reviews WHERE assignment_id = ?1 AND student_id = ?2",
                ids,
            )?,
        };
        Ok(())
    }

    /// Students whose current grade was reviewed. Grading a student again
    /// makes the review of the old grade count no more.
    pub fn reviewed(
        &self,
        assignment_id: u64,
    ) -> Result<std::collections::BTreeSet<u64>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT r.student_id FROM reviews r
             JOIN stage_results g ON g.assignment_id = r.assignment_id
               AND g.student_id = r.student_id AND g.stage = 'grade'
             WHERE r.assignment_id = ?1 AND g.ok = 1 AND g.updated_at <= r.reviewed_at",
        )?;
        let rows = stmt.query_map([sql_id(assignment_id)], |row| row.get(0))?;
        Ok(rows
            .map(|id| id.map(from_sql_id))
            .collect::<Result<_, _>>()?)
    }

    // ----- run locks -----

    /// Takes the run lock for an assignment, or reports who holds it. A lock
    /// whose heartbeat is older than [`RUN_LOCK_STALE_SECS`] is taken over;
    /// re-locking from the same process succeeds.
    pub fn lock_run(&self, assignment_id: u64, source: Source, pid: u32) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now();
        if let Some(holder) = Self::read_lock(&tx, assignment_id)?
            && holder.pid != pid
            && now - holder.heartbeat < RUN_LOCK_STALE_SECS
        {
            return Err(StoreError::Locked(holder));
        }
        tx.execute(
            "INSERT OR REPLACE INTO run_locks (assignment_id, source, pid, acquired_at, heartbeat)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![sql_id(assignment_id), source.as_str(), pid, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Refreshes a held lock so others do not consider it abandoned.
    pub fn heartbeat_run(&self, assignment_id: u64, pid: u32) -> Result<(), StoreError> {
        self.conn().execute(
            "UPDATE run_locks SET heartbeat = ?3 WHERE assignment_id = ?1 AND pid = ?2",
            params![sql_id(assignment_id), pid, now()],
        )?;
        Ok(())
    }

    /// Releases the lock if this process holds it.
    pub fn unlock_run(&self, assignment_id: u64, pid: u32) -> Result<(), StoreError> {
        self.conn().execute(
            "DELETE FROM run_locks WHERE assignment_id = ?1 AND pid = ?2",
            params![sql_id(assignment_id), pid],
        )?;
        Ok(())
    }

    /// The live (non-stale) holder of an assignment's run lock.
    pub fn run_lock(&self, assignment_id: u64) -> Result<Option<RunLock>, StoreError> {
        let conn = self.conn();
        Ok(Self::read_lock(&conn, assignment_id)?
            .filter(|l| now() - l.heartbeat < RUN_LOCK_STALE_SECS))
    }

    fn read_lock(conn: &Connection, assignment_id: u64) -> Result<Option<RunLock>, StoreError> {
        Ok(conn
            .query_row(
                "SELECT source, pid, acquired_at, heartbeat FROM run_locks WHERE assignment_id = ?1",
                [sql_id(assignment_id)],
                |row| {
                    Ok(RunLock {
                        source: Source::parse(&row.get::<_, String>(0)?),
                        pid: row.get(1)?,
                        acquired_at: row.get(2)?,
                        heartbeat: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    // ----- similarity -----

    /// Replaces an assignment's similarity results.
    pub fn save_similarity(
        &self,
        assignment_id: u64,
        students: usize,
        pairs: &[SimilarityPair],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM similarity_pairs WHERE assignment_id = ?1",
            [sql_id(assignment_id)],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO similarity_pairs
                   (assignment_id, student_a, student_b, score, code_a, code_b, text_a, text_b)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for p in pairs {
                stmt.execute(params![
                    sql_id(assignment_id),
                    sql_id(p.student_a),
                    sql_id(p.student_b),
                    p.score,
                    p.code.map(|c| c.0),
                    p.code.map(|c| c.1),
                    p.text.map(|t| t.0),
                    p.text.map(|t| t.1),
                ])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO similarity_runs (assignment_id, students, computed_at)
             VALUES (?1, ?2, ?3)",
            params![
                sql_id(assignment_id),
                i64::try_from(students).unwrap_or(i64::MAX),
                now()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Stored pairs scoring at least `min_score`, highest first, plus when
    /// they were computed (`None` if never).
    pub fn similarity(
        &self,
        assignment_id: u64,
        min_score: f64,
    ) -> Result<(Option<i64>, Vec<SimilarityPair>), StoreError> {
        let conn = self.conn();
        let computed_at: Option<i64> = conn
            .query_row(
                "SELECT computed_at FROM similarity_runs WHERE assignment_id = ?1",
                [sql_id(assignment_id)],
                |row| row.get(0),
            )
            .optional()?;
        let mut stmt = conn.prepare(
            "SELECT student_a, student_b, score, code_a, code_b, text_a, text_b
             FROM similarity_pairs WHERE assignment_id = ?1 AND score >= ?2
             ORDER BY score DESC, student_a, student_b",
        )?;
        let rows = stmt.query_map(params![sql_id(assignment_id), min_score], |row| {
            let pair = |a: Option<f64>, b: Option<f64>| a.zip(b);
            Ok(SimilarityPair {
                student_a: from_sql_id(row.get(0)?),
                student_b: from_sql_id(row.get(1)?),
                score: row.get(2)?,
                code: pair(row.get(3)?, row.get(4)?),
                text: pair(row.get(5)?, row.get(6)?),
            })
        })?;
        Ok((computed_at, rows.collect::<Result<_, _>>()?))
    }

    /// Changes whenever another connection (another process) commits, so a
    /// viewer can poll it cheaply to notice outside edits.
    pub fn data_version(&self) -> Result<i64, StoreError> {
        Ok(self
            .conn()
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }
}

/// Canvas ids are positive and far below `i64::MAX`; SQLite integers are i64.
fn sql_id(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn from_sql_id(id: i64) -> u64 {
    u64::try_from(id).unwrap_or_default()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn student(id: u64, name: &str) -> Student {
        Student {
            id,
            name: name.into(),
            sortable_name: name.split(' ').rev().collect::<Vec<_>>().join(", "),
            alias: None,
        }
    }

    #[test]
    fn migrations_are_valid() {
        Migrations::from_slice(MIGRATIONS).validate().unwrap();
    }

    #[test]
    fn a_review_lasts_until_the_student_is_graded_again() {
        let store = Store::in_memory().unwrap();
        // Nothing graded: nothing reviewed.
        store.set_reviewed(2, 10, Some(Source::Gui)).unwrap();
        assert!(store.reviewed(2).unwrap().is_empty());
        for id in [10, 11] {
            store
                .record_ok(2, id, Stage::Grade, "h", &json!({}))
                .unwrap();
        }
        store.set_reviewed(2, 10, Some(Source::Gui)).unwrap();
        assert_eq!(Vec::from_iter(store.reviewed(2).unwrap()), [10]);
        assert!(store.reviewed(3).unwrap().is_empty());
        store
            .conn()
            .execute("UPDATE stage_results SET updated_at = updated_at + 60", [])
            .unwrap();
        assert!(store.reviewed(2).unwrap().is_empty());
        store.set_reviewed(2, 10, None).unwrap();
        assert!(store.reviewed(2).unwrap().is_empty());
    }

    #[test]
    fn roster_upsert_keeps_aliases() {
        let store = Store::in_memory().unwrap();
        store
            .upsert_students(
                1,
                &[student(10, "Ada Lovelace"), student(11, "Alan Turing")],
            )
            .unwrap();
        store.set_alias(1, 10, Some("Ada")).unwrap();
        store
            .upsert_students(1, &[student(10, "Ada King Lovelace")])
            .unwrap();
        let roster = store.students(1).unwrap();
        assert_eq!(roster.len(), 2);
        let ada = roster.iter().find(|s| s.id == 10).unwrap();
        assert_eq!(ada.name, "Ada King Lovelace");
        assert_eq!(ada.display_name(), "Ada");
        assert_eq!(store.students(2).unwrap(), vec![]);
    }

    #[test]
    fn submissions_round_trip() {
        let store = Store::in_memory().unwrap();
        let sub = Submission {
            student_id: 10,
            submitted_at: Some("2026-11-01T12:00:00Z".into()),
            late: true,
            missing: false,
            workflow_state: "submitted".into(),
            attempt: Some(2),
            late_policy_status: Some("late".into()),
            excused: false,
            seconds_late: 7200,
            points_deducted: 1.5,
        };
        store
            .upsert_submissions(5, std::slice::from_ref(&sub))
            .unwrap();
        assert_eq!(store.submissions(5).unwrap(), vec![sub]);
    }

    #[test]
    fn cache_hits_only_on_matching_successful_hash() {
        let store = Store::in_memory().unwrap();
        let output = json!({"score": 9.5});
        store.record_ok(5, 10, Stage::Grade, "h1", &output).unwrap();
        assert_eq!(
            store
                .cached::<serde_json::Value>(5, 10, Stage::Grade, "h1")
                .unwrap(),
            Some(output)
        );
        assert_eq!(
            store
                .cached::<serde_json::Value>(5, 10, Stage::Grade, "h2")
                .unwrap(),
            None
        );
        // A failure replaces the result and is never served from cache.
        store
            .record_error(5, 10, Stage::Grade, "h1", "timeout")
            .unwrap();
        assert_eq!(
            store
                .cached::<serde_json::Value>(5, 10, Stage::Grade, "h1")
                .unwrap(),
            None
        );
        let results = store.stage_results(5, Stage::Grade).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, Err("timeout".to_owned()));
    }

    #[test]
    fn invalidate_one_or_all() {
        let store = Store::in_memory().unwrap();
        for student in [1, 2, 3] {
            store
                .record_ok(5, student, Stage::Convert, "h", &"md")
                .unwrap();
        }
        assert_eq!(store.invalidate(5, Stage::Convert, Some(2)).unwrap(), 1);
        assert_eq!(store.invalidate(5, Stage::Grade, None).unwrap(), 0);
        assert_eq!(store.invalidate(5, Stage::Convert, None).unwrap(), 2);
    }

    #[test]
    fn overrides_set_update_and_clear() {
        let store = Store::in_memory().unwrap();
        let mut value = GradeOverride {
            criterion: "q1".into(),
            rating: Some("partial".into()),
            feedback: None,
            source: Source::Mcp,
            updated_at: 0,
        };
        store.set_override(5, 10, &value).unwrap();
        value.feedback = Some("Close — check the edge case.".into());
        store.set_override(5, 10, &value).unwrap();
        let stored = store.overrides(5, 10).unwrap();
        assert!(stored[0].updated_at > 0);
        value.updated_at = stored[0].updated_at;
        assert_eq!(stored, vec![value]);
        store
            .set_override(
                5,
                10,
                &GradeOverride {
                    criterion: "q1".into(),
                    rating: None,
                    feedback: None,
                    source: Source::Gui,
                    updated_at: 0,
                },
            )
            .unwrap();
        assert_eq!(store.overrides(5, 10).unwrap(), vec![]);
    }

    #[test]
    fn run_lock_excludes_others_until_released_or_stale() {
        let store = Store::in_memory().unwrap();
        store.lock_run(5, Source::Gui, 100).unwrap();
        store.lock_run(5, Source::Gui, 100).unwrap(); // same process: fine
        let Err(StoreError::Locked(holder)) = store.lock_run(5, Source::Mcp, 200) else {
            panic!("second process must be refused");
        };
        assert_eq!(holder.source, Source::Gui);
        assert!(
            store.lock_run(6, Source::Mcp, 200).is_ok(),
            "other assignment"
        );
        store.unlock_run(5, 200).unwrap(); // not the holder: no effect
        assert!(store.run_lock(5).unwrap().is_some());
        store.unlock_run(5, 100).unwrap();
        assert_eq!(store.run_lock(5).unwrap(), None);
        store.lock_run(5, Source::Mcp, 200).unwrap();

        // A crashed holder's lock goes stale and can be taken over.
        store
            .conn()
            .execute("UPDATE run_locks SET heartbeat = heartbeat - 1000", [])
            .unwrap();
        assert_eq!(store.run_lock(5).unwrap(), None);
        store.lock_run(5, Source::Cli, 300).unwrap();
        store.heartbeat_run(5, 300).unwrap();
        assert_eq!(store.run_lock(5).unwrap().unwrap().source, Source::Cli);
    }

    #[test]
    fn similarity_results_replace_and_filter() {
        let store = Store::in_memory().unwrap();
        assert_eq!(store.similarity(5, 0.0).unwrap(), (None, vec![]));
        let pair = |a, b, score| SimilarityPair {
            student_a: a,
            student_b: b,
            score,
            code: Some((score, 0.5)),
            text: None,
        };
        store
            .save_similarity(5, 3, &[pair(1, 2, 0.4), pair(1, 3, 0.9)])
            .unwrap();
        let (at, pairs) = store.similarity(5, 0.5).unwrap();
        assert!(at.is_some());
        assert_eq!(pairs, vec![pair(1, 3, 0.9)]);
        store.save_similarity(5, 3, &[pair(2, 3, 0.7)]).unwrap();
        assert_eq!(store.similarity(5, 0.0).unwrap().1, vec![pair(2, 3, 0.7)]);
    }

    #[test]
    fn data_version_tracks_other_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let viewer = Store::open(&path).unwrap();
        let writer = Store::open(&path).unwrap();
        let before = viewer.data_version().unwrap();
        writer.record_ok(1, 1, Stage::Fetch, "h", &true).unwrap();
        assert_ne!(viewer.data_version().unwrap(), before);
    }

    #[test]
    fn file_database_persists_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".tata/state.db");
        Store::open(&path)
            .unwrap()
            .record_ok(1, 1, Stage::Fetch, "h", &true)
            .unwrap();
        let again = Store::open(&path).unwrap();
        assert_eq!(
            again.cached::<bool>(1, 1, Stage::Fetch, "h").unwrap(),
            Some(true)
        );
    }
}
