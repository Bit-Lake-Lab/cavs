//! SQLite persistence: projects, per-section operation history and settings.

use crate::error::DesktopError;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A local CAVS Desktop project (spec §7, §43.1). Everything a user does is
/// scoped to a project and stored under its output folder.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    pub engine: String,
    pub output_folder: String,
    pub created_at: String,
    pub updated_at: String,
}

/// One entry in a section's history table (spec §5, §25, §26).
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OperationRecord {
    pub id: String,
    pub project_id: String,
    pub section: String,
    pub kind: String,
    pub title: String,
    pub status: String, // "completed" | "failed"
    pub created_at: String,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub result: Value,
    pub artifact_dir: String,
    #[serde(default)]
    pub error: Option<Value>,
    /// Names of generated files inside `artifact_dir` (for the "open folder" UX).
    #[serde(default)]
    pub files: Vec<String>,
}

pub fn open() -> Result<Connection, DesktopError> {
    let path = crate::storage::db_path()?;
    let conn = Connection::open(&path).map_err(DesktopError::db)?;
    init(&conn)?;
    Ok(conn)
}

fn init(conn: &Connection) -> Result<(), DesktopError> {
    // Create tables first. Note: no index that references project_id yet — a
    // database created before projects existed will not have that column until
    // the migration below runs.
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS projects (
            id            TEXT PRIMARY KEY,
            name          TEXT NOT NULL,
            icon          TEXT,
            engine        TEXT NOT NULL,
            output_folder TEXT NOT NULL,
            created_at    TEXT NOT NULL,
            updated_at    TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS operations (
            id           TEXT PRIMARY KEY,
            project_id   TEXT NOT NULL DEFAULT '',
            section      TEXT NOT NULL,
            kind         TEXT NOT NULL,
            title        TEXT NOT NULL,
            status       TEXT NOT NULL,
            created_at   TEXT NOT NULL,
            params       TEXT NOT NULL,
            result       TEXT NOT NULL,
            error        TEXT,
            artifact_dir TEXT NOT NULL,
            files        TEXT NOT NULL DEFAULT '[]'
        );

        CREATE TABLE IF NOT EXISTS settings (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
    )
    .map_err(DesktopError::db)?;

    // Migration: add project_id to pre-existing `operations` tables. Ignored
    // (duplicate-column error) when the column already exists.
    let _ = conn.execute(
        "ALTER TABLE operations ADD COLUMN project_id TEXT NOT NULL DEFAULT ''",
        [],
    );

    // Now the column is guaranteed to exist — safe to index it.
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_operations_project_section
             ON operations(project_id, section, created_at DESC)",
        [],
    )
    .map_err(DesktopError::db)?;

    // Migration: timestamps in the stored form (see `timestamp`). Earlier
    // versions wrote local time with the machine's offset and 0, 3, 6 or 9
    // fractional digits, so text order — what `ORDER BY` uses — was not time
    // order once the offset changed (daylight saving, travel). Like the steps
    // above it runs at every open: only rows not yet in the stored form are
    // read, so a converted database costs a scan of three columns (the
    // operations one from the index) and no write, and rows an older build
    // writes after a downgrade are converted at the next start. A failure
    // leaves every row as it was and does not stop the app: the values still
    // display correctly.
    match normalize_timestamps(conn) {
        Ok(m) if m.unparseable > 0 => eprintln!(
            "cavs-desktop: {} stored timestamp(s) are not RFC 3339; left as they were",
            m.unparseable
        ),
        Ok(_) => {}
        Err(e) => eprintln!("cavs-desktop: could not convert stored timestamps to UTC: {e}"),
    }

    Ok(())
}

/// Every column that holds a timestamp from `timestamp::now_utc`.
const TIMESTAMP_COLUMNS: [(&str, &str); 3] = [
    ("projects", "created_at"),
    ("projects", "updated_at"),
    ("operations", "created_at"),
];

#[derive(Debug, Default, PartialEq, Eq)]
struct TimestampMigration {
    rewritten: usize,
    unparseable: usize,
}

/// Rewrites every timestamp not in the stored form into it, in one
/// transaction. Values that are not an RFC 3339 instant are left untouched.
fn normalize_timestamps(conn: &Connection) -> rusqlite::Result<TimestampMigration> {
    let tx = conn.unchecked_transaction()?;
    let mut migration = TimestampMigration::default();
    for (table, column) in TIMESTAMP_COLUMNS {
        let pending: Vec<(i64, String)> = tx
            .prepare(&format!(
                "SELECT rowid, {column} FROM {table}
                 WHERE typeof({column}) = 'text' AND {column} NOT GLOB ?1"
            ))?
            .query_map([crate::timestamp::SQL_GLOB], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if pending.is_empty() {
            continue;
        }
        let mut update = tx.prepare(&format!(
            "UPDATE {table} SET {column} = ?1 WHERE rowid = ?2"
        ))?;
        for (rowid, value) in pending {
            match crate::timestamp::normalize(&value) {
                Some(utc) => {
                    update.execute(params![utc, rowid])?;
                    migration.rewritten += 1;
                }
                None => migration.unparseable += 1,
            }
        }
    }
    tx.commit()?;
    Ok(migration)
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

fn row_to_project(row: &rusqlite::Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get("id")?,
        name: row.get("name")?,
        icon: row.get("icon")?,
        engine: row.get("engine")?,
        output_folder: row.get("output_folder")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

pub fn insert_project(conn: &Connection, p: &Project) -> Result<(), DesktopError> {
    conn.execute(
        "INSERT INTO projects (id, name, icon, engine, output_folder, created_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![p.id, p.name, p.icon, p.engine, p.output_folder, p.created_at, p.updated_at],
    )?;
    Ok(())
}

pub fn update_project(conn: &Connection, p: &Project) -> Result<(), DesktopError> {
    conn.execute(
        "UPDATE projects SET name=?2, icon=?3, engine=?4, output_folder=?5, updated_at=?6
         WHERE id=?1",
        params![p.id, p.name, p.icon, p.engine, p.output_folder, p.updated_at],
    )?;
    Ok(())
}

pub fn list_projects(conn: &Connection) -> Result<Vec<Project>, DesktopError> {
    let mut stmt = conn.prepare("SELECT * FROM projects ORDER BY updated_at DESC")?;
    let rows = stmt
        .query_map([], row_to_project)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get_project(conn: &Connection, id: &str) -> Result<Option<Project>, DesktopError> {
    let mut stmt = conn.prepare("SELECT * FROM projects WHERE id = ?1")?;
    Ok(stmt.query_row(params![id], row_to_project).optional()?)
}

pub fn delete_project(conn: &Connection, id: &str) -> Result<(), DesktopError> {
    conn.execute("DELETE FROM operations WHERE project_id = ?1", params![id])?;
    conn.execute("DELETE FROM projects WHERE id = ?1", params![id])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

pub fn insert_operation(conn: &Connection, rec: &OperationRecord) -> Result<(), DesktopError> {
    conn.execute(
        "INSERT INTO operations
            (id, project_id, section, kind, title, status, created_at, params, result, error, artifact_dir, files)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            rec.id,
            rec.project_id,
            rec.section,
            rec.kind,
            rec.title,
            rec.status,
            rec.created_at,
            rec.params.to_string(),
            rec.result.to_string(),
            rec.error.as_ref().map(|e| e.to_string()),
            rec.artifact_dir,
            serde_json::to_string(&rec.files).unwrap_or_else(|_| "[]".into()),
        ],
    )?;
    Ok(())
}

fn row_to_record(row: &rusqlite::Row) -> rusqlite::Result<OperationRecord> {
    let params_s: String = row.get("params")?;
    let result_s: String = row.get("result")?;
    let error_s: Option<String> = row.get("error")?;
    let files_s: String = row.get("files")?;
    Ok(OperationRecord {
        id: row.get("id")?,
        project_id: row.get("project_id")?,
        section: row.get("section")?,
        kind: row.get("kind")?,
        title: row.get("title")?,
        status: row.get("status")?,
        created_at: row.get("created_at")?,
        params: serde_json::from_str(&params_s).unwrap_or(Value::Null),
        result: serde_json::from_str(&result_s).unwrap_or(Value::Null),
        error: error_s.and_then(|s| serde_json::from_str(&s).ok()),
        artifact_dir: row.get("artifact_dir")?,
        files: serde_json::from_str(&files_s).unwrap_or_default(),
    })
}

pub fn list_operations(
    conn: &Connection,
    project_id: &str,
    section: &str,
) -> Result<Vec<OperationRecord>, DesktopError> {
    let mut stmt = conn.prepare(
        "SELECT * FROM operations WHERE project_id = ?1 AND section = ?2
         ORDER BY created_at DESC, rowid DESC",
    )?;
    let rows = stmt
        .query_map(params![project_id, section], row_to_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn list_project_operations(
    conn: &Connection,
    project_id: &str,
) -> Result<Vec<OperationRecord>, DesktopError> {
    let mut stmt = conn.prepare(
        "SELECT * FROM operations WHERE project_id = ?1 ORDER BY created_at DESC, rowid DESC",
    )?;
    let rows = stmt
        .query_map(params![project_id], row_to_record)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get_operation(conn: &Connection, id: &str) -> Result<Option<OperationRecord>, DesktopError> {
    let mut stmt = conn.prepare("SELECT * FROM operations WHERE id = ?1")?;
    Ok(stmt.query_row(params![id], row_to_record).optional()?)
}

pub fn delete_operation(conn: &Connection, id: &str) -> Result<(), DesktopError> {
    conn.execute("DELETE FROM operations WHERE id = ?1", params![id])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>, DesktopError> {
    let mut stmt = conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
    Ok(stmt
        .query_row(params![key], |r| r.get::<_, String>(0))
        .optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), DesktopError> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        conn
    }

    fn migrated(rewritten: usize, unparseable: usize) -> TimestampMigration {
        TimestampMigration {
            rewritten,
            unparseable,
        }
    }

    fn project(id: &str, created_at: &str, updated_at: &str) -> Project {
        Project {
            id: id.into(),
            name: id.into(),
            icon: None,
            engine: "cavs".into(),
            output_folder: "/tmp/out".into(),
            created_at: created_at.into(),
            updated_at: updated_at.into(),
        }
    }

    fn operation(id: &str, project_id: &str, created_at: &str) -> OperationRecord {
        OperationRecord {
            id: id.into(),
            project_id: project_id.into(),
            section: "pack".into(),
            kind: "pack".into(),
            title: id.into(),
            status: "completed".into(),
            created_at: created_at.into(),
            params: Value::Null,
            result: Value::Null,
            artifact_dir: "/tmp/out".into(),
            error: None,
            files: Vec::new(),
        }
    }

    fn operation_ids(conn: &Connection, project_id: &str) -> Vec<String> {
        let ops = list_operations(conn, project_id, "pack").unwrap();
        ops.into_iter().map(|r| r.id).collect()
    }

    fn project_ids(conn: &Connection) -> Vec<String> {
        let projects = list_projects(conn).unwrap();
        projects.into_iter().map(|p| p.id).collect()
    }

    fn created_at(conn: &Connection, id: &str) -> String {
        get_operation(conn, id).unwrap().unwrap().created_at
    }

    #[test]
    fn old_operation_timestamps_become_ordered_utc() {
        let conn = memory_db();
        // As earlier versions wrote them: local time with the offset of the
        // moment (summer time, winter time, abroad...), 0/3/6/9 digits.
        let old = [
            ("a", "2026-10-25T02:30:00+02:00"),
            ("b", "2026-10-25T02:10:00.123+01:00"),
            ("c", "2026-10-24T21:05:00.250-04:00"),
            ("d", "2026-10-25T01:20:00.987654321+00:00"),
            ("e", "2026-10-25T06:45:00.500000+05:30"),
        ];
        let utc = [
            ("a", "2026-10-25T00:30:00.000000Z"),
            ("b", "2026-10-25T01:10:00.123000Z"),
            ("c", "2026-10-25T01:05:00.250000Z"),
            ("d", "2026-10-25T01:20:00.987654Z"),
            ("e", "2026-10-25T01:15:00.500000Z"),
        ];
        for (id, at) in old {
            insert_operation(&conn, &operation(id, "p", at)).unwrap();
        }
        // Text order, not time order.
        assert_eq!(operation_ids(&conn, "p"), ["e", "a", "b", "d", "c"]);

        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(5, 0));
        for (id, at) in utc {
            assert_eq!(created_at(&conn, id), at, "{id}");
        }
        assert_eq!(operation_ids(&conn, "p"), ["d", "e", "b", "c", "a"]);

        // Opening again converts nothing and changes nothing.
        init(&conn).unwrap();
        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(0, 0));
        for (id, at) in utc {
            assert_eq!(created_at(&conn, id), at, "{id}");
        }
    }

    #[test]
    fn old_project_timestamps_become_ordered_utc() {
        let conn = memory_db();
        let summer = project(
            "summer",
            "2026-03-01T10:00:00+01:00",
            "2026-03-29T03:30:00+02:00",
        );
        let london = project(
            "london",
            "2026-03-01T09:30:00.125+00:00",
            "2026-03-29T01:59:00.500+00:00",
        );
        insert_project(&conn, &summer).unwrap();
        insert_project(&conn, &london).unwrap();
        // Text order, not time order.
        assert_eq!(project_ids(&conn), ["summer", "london"]);

        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(4, 0));
        assert_eq!(project_ids(&conn), ["london", "summer"]);
        let summer = get_project(&conn, "summer").unwrap().unwrap();
        assert_eq!(summer.created_at, "2026-03-01T09:00:00.000000Z");
        assert_eq!(summer.updated_at, "2026-03-29T01:30:00.000000Z");
        let london = get_project(&conn, "london").unwrap().unwrap();
        assert_eq!(london.created_at, "2026-03-01T09:30:00.125000Z");
        assert_eq!(london.updated_at, "2026-03-29T01:59:00.500000Z");
    }

    #[test]
    fn unparseable_timestamps_are_left_untouched() {
        let conn = memory_db();
        for (id, at) in [
            ("fine", "2026-10-25T02:30:00+02:00"),
            ("words", "not a date"),
            ("no-offset", "2026-10-25 10:00"),
        ] {
            insert_operation(&conn, &operation(id, "p", at)).unwrap();
        }
        // Not even text: skipped, and does not make the migration fail.
        conn.execute(
            "INSERT INTO projects (id, name, engine, output_folder, created_at, updated_at)
             VALUES ('blob', 'blob', 'cavs', '/tmp/out', X'00', '2026-10-25T00:30:00Z')",
            [],
        )
        .unwrap();

        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(2, 2));
        assert_eq!(created_at(&conn, "fine"), "2026-10-25T00:30:00.000000Z");
        assert_eq!(created_at(&conn, "words"), "not a date");
        assert_eq!(created_at(&conn, "no-offset"), "2026-10-25 10:00");
        let (kind, updated): (String, String) = conn
            .query_row(
                "SELECT typeof(created_at), updated_at FROM projects WHERE id = 'blob'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kind, "blob");
        assert_eq!(updated, "2026-10-25T00:30:00.000000Z");

        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(0, 2));
        assert_eq!(created_at(&conn, "words"), "not a date");
        assert_eq!(created_at(&conn, "no-offset"), "2026-10-25 10:00");
    }

    #[test]
    fn new_timestamps_are_already_in_the_stored_form() {
        let conn = memory_db();
        let now = crate::timestamp::now_utc();
        insert_project(&conn, &project("p", &now, &now)).unwrap();
        insert_operation(&conn, &operation("op", "p", &now)).unwrap();
        assert_eq!(normalize_timestamps(&conn).unwrap(), migrated(0, 0));
        assert_eq!(created_at(&conn, "op"), now);
    }
}
