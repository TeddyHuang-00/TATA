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
const MIGRATIONS: &[M<'static>] = &[M::up(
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
)];

/// Pipeline stages whose per-student results are cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Fetch,
    Convert,
    Grade,
    Embed,
}

impl Stage {
    pub const ALL: [Self; 4] = [Self::Fetch, Self::Convert, Self::Grade, Self::Embed];

    pub fn as_str(self) -> &'static str {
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
#[derive(Debug, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Submission {
    pub student_id: u64,
    /// RFC 3339 timestamp, absent if never submitted.
    pub submitted_at: Option<String>,
    pub late: bool,
    pub missing: bool,
    pub workflow_state: String,
    pub attempt: Option<u32>,
}

/// A stored stage result.
#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GradeOverride {
    pub criterion: String,
    /// Replacement rating label, if changed.
    pub rating: Option<String>,
    /// Replacement feedback, if changed.
    pub feedback: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("database migration failed: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("stored JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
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
                   (assignment_id, student_id, submitted_at, late, missing, workflow_state, attempt)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (assignment_id, student_id) DO UPDATE SET
                   submitted_at = excluded.submitted_at, late = excluded.late,
                   missing = excluded.missing, workflow_state = excluded.workflow_state,
                   attempt = excluded.attempt",
            )?;
            for s in submissions {
                stmt.execute(params![
                    sql_id(assignment_id),
                    sql_id(s.student_id),
                    s.submitted_at,
                    s.late,
                    s.missing,
                    s.workflow_state,
                    s.attempt
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn submissions(&self, assignment_id: u64) -> Result<Vec<Submission>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT student_id, submitted_at, late, missing, workflow_state, attempt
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

    /// Forgets results of `stage` so it reruns (all students when `student_id` is `None`).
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
               (assignment_id, student_id, criterion, rating, feedback, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (assignment_id, student_id, criterion) DO UPDATE SET
               rating = excluded.rating, feedback = excluded.feedback,
               updated_at = excluded.updated_at",
            params![
                sql_id(assignment_id),
                sql_id(student_id),
                value.criterion,
                value.rating,
                value.feedback,
                now()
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
            "SELECT criterion, rating, feedback FROM grade_overrides
             WHERE assignment_id = ?1 AND student_id = ?2 ORDER BY criterion",
        )?;
        let rows = stmt.query_map(params![sql_id(assignment_id), sql_id(student_id)], |row| {
            Ok(GradeOverride {
                criterion: row.get(0)?,
                rating: row.get(1)?,
                feedback: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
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
        };
        store.set_override(5, 10, &value).unwrap();
        value.feedback = Some("Close — check the edge case.".into());
        store.set_override(5, 10, &value).unwrap();
        assert_eq!(store.overrides(5, 10).unwrap(), vec![value]);
        store
            .set_override(
                5,
                10,
                &GradeOverride {
                    criterion: "q1".into(),
                    rating: None,
                    feedback: None,
                },
            )
            .unwrap();
        assert_eq!(store.overrides(5, 10).unwrap(), vec![]);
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
