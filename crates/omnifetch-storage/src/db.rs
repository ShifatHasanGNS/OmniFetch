use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use omnifetch_core::{ByteRange, OmniError, TaskId, TaskState};
use rusqlite::{Connection, OptionalExtension, params};

/// Persisted metadata for a download task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub task_id: TaskId,
    pub url: String,
    pub output_path: String,
    pub state: TaskState,
    pub total_bytes: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Persisted progress of an individual byte-range segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRecord {
    pub segment_index: u32,
    pub range: ByteRange,
    pub downloaded_bytes: u64,
}

/// SQLite-backed persistence store for crash-safe task & segment resume.
#[derive(Clone)]
pub struct StateStore {
    conn: Arc<Mutex<Connection>>,
}

impl StateStore {
    /// Opens (or creates) a SQLite database at `path` with WAL mode enabled.
    pub fn open(path: &Path) -> Result<Self, OmniError> {
        let conn = Connection::open(path).map_err(sqlite_err)?;
        Self::init(conn)
    }

    /// Creates an isolated in-memory database (useful for tests).
    pub fn open_in_memory() -> Result<Self, OmniError> {
        let conn = Connection::open_in_memory().map_err(sqlite_err)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, OmniError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS tasks (
                task_id       TEXT PRIMARY KEY,
                url           TEXT NOT NULL,
                output_path   TEXT NOT NULL,
                state         TEXT NOT NULL,
                total_bytes   INTEGER,
                etag          TEXT,
                last_modified TEXT,
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS segments (
                task_id            TEXT NOT NULL,
                segment_index      INTEGER NOT NULL,
                start_byte         INTEGER NOT NULL,
                end_byte_exclusive INTEGER NOT NULL,
                downloaded_bytes   INTEGER NOT NULL,
                PRIMARY KEY (task_id, segment_index),
                FOREIGN KEY (task_id) REFERENCES tasks(task_id) ON DELETE CASCADE
            );
            ",
        )
        .map_err(sqlite_err)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_task(&self, record: &TaskRecord) -> Result<(), OmniError> {
        let now = now_ms();
        let state_json = serde_json_state(record.state);
        let conn = self.lock_conn()?;
        conn.execute(
            "
            INSERT INTO tasks (task_id, url, output_path, state, total_bytes, etag, last_modified, created_at_ms, updated_at_ms)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
            ON CONFLICT(task_id) DO UPDATE SET
                url = excluded.url,
                output_path = excluded.output_path,
                state = excluded.state,
                total_bytes = excluded.total_bytes,
                etag = excluded.etag,
                last_modified = excluded.last_modified,
                updated_at_ms = excluded.updated_at_ms
            ",
            params![
                record.task_id.to_string(),
                record.url,
                record.output_path,
                state_json,
                record.total_bytes.map(|v| v as i64),
                record.etag,
                record.last_modified,
                now as i64,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn update_task_state(&self, task_id: TaskId, state: TaskState) -> Result<(), OmniError> {
        let now = now_ms();
        let conn = self.lock_conn()?;
        let affected = conn
            .execute(
                "UPDATE tasks SET state = ?1, updated_at_ms = ?2 WHERE task_id = ?3",
                params![serde_json_state(state), now as i64, task_id.to_string()],
            )
            .map_err(sqlite_err)?;
        if affected == 0 {
            return Err(OmniError::Storage(format!("task {task_id} not found")));
        }
        Ok(())
    }

    pub fn get_task(&self, task_id: TaskId) -> Result<Option<TaskRecord>, OmniError> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT url, output_path, state, total_bytes, etag, last_modified FROM tasks WHERE task_id = ?1",
                params![task_id.to_string()],
                |row| {
                    let url: String = row.get(0)?;
                    let output_path: String = row.get(1)?;
                    let state_str: String = row.get(2)?;
                    let total_bytes: Option<i64> = row.get(3)?;
                    let etag: Option<String> = row.get(4)?;
                    let last_modified: Option<String> = row.get(5)?;
                    Ok((url, output_path, state_str, total_bytes, etag, last_modified))
                },
            )
            .optional()
            .map_err(sqlite_err)?;

        match row {
            None => Ok(None),
            Some((url, output_path, state_str, total_bytes, etag, last_modified)) => {
                let state = parse_state(&state_str)?;
                Ok(Some(TaskRecord {
                    task_id,
                    url,
                    output_path,
                    state,
                    total_bytes: total_bytes.map(|v| v as u64),
                    etag,
                    last_modified,
                }))
            }
        }
    }

    pub fn save_segments(
        &self,
        task_id: TaskId,
        segments: &[SegmentRecord],
    ) -> Result<(), OmniError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        tx.execute(
            "DELETE FROM segments WHERE task_id = ?1",
            params![task_id.to_string()],
        )
        .map_err(sqlite_err)?;

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO segments (task_id, segment_index, start_byte, end_byte_exclusive, downloaded_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(sqlite_err)?;
            for seg in segments {
                stmt.execute(params![
                    task_id.to_string(),
                    seg.segment_index,
                    seg.range.start_byte as i64,
                    seg.range.end_byte_exclusive as i64,
                    seg.downloaded_bytes as i64,
                ])
                .map_err(sqlite_err)?;
            }
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn update_segment_progress(
        &self,
        task_id: TaskId,
        segment_index: u32,
        downloaded_bytes: u64,
    ) -> Result<(), OmniError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE segments SET downloaded_bytes = ?1 WHERE task_id = ?2 AND segment_index = ?3",
            params![downloaded_bytes as i64, task_id.to_string(), segment_index],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn load_segments(&self, task_id: TaskId) -> Result<Vec<SegmentRecord>, OmniError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT segment_index, start_byte, end_byte_exclusive, downloaded_bytes
                 FROM segments WHERE task_id = ?1 ORDER BY segment_index ASC",
            )
            .map_err(sqlite_err)?;

        let rows = stmt
            .query_map(params![task_id.to_string()], |row| {
                let index: u32 = row.get(0)?;
                let start: i64 = row.get(1)?;
                let end: i64 = row.get(2)?;
                let downloaded: i64 = row.get(3)?;
                Ok((index, start as u64, end as u64, downloaded as u64))
            })
            .map_err(sqlite_err)?;

        let mut out = Vec::new();
        for row in rows {
            let (segment_index, start, end, downloaded_bytes) = row.map_err(sqlite_err)?;
            let range = ByteRange::new(start, end)?;
            out.push(SegmentRecord {
                segment_index,
                range,
                downloaded_bytes,
            });
        }
        Ok(out)
    }

    fn lock_conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>, OmniError> {
        self.conn
            .lock()
            .map_err(|_| OmniError::Storage("SQLite mutex poisoned".into()))
    }
}

fn sqlite_err(err: rusqlite::Error) -> OmniError {
    OmniError::Storage(err.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn serde_json_state(state: TaskState) -> &'static str {
    match state {
        TaskState::Queued => "Queued",
        TaskState::Scheduled => "Scheduled",
        TaskState::Probing => "Probing",
        TaskState::Downloading => "Downloading",
        TaskState::Paused => "Paused",
        TaskState::PostProcessing => "PostProcessing",
        TaskState::Seeding => "Seeding",
        TaskState::WaitingAuth => "WaitingAuth",
        TaskState::ExpiredUrl => "ExpiredUrl",
        TaskState::Completed => "Completed",
        TaskState::Failed => "Failed",
        TaskState::Cancelled => "Cancelled",
    }
}

fn parse_state(raw: &str) -> Result<TaskState, OmniError> {
    match raw {
        "Queued" => Ok(TaskState::Queued),
        "Scheduled" => Ok(TaskState::Scheduled),
        "Probing" => Ok(TaskState::Probing),
        "Downloading" => Ok(TaskState::Downloading),
        "Paused" => Ok(TaskState::Paused),
        "PostProcessing" => Ok(TaskState::PostProcessing),
        "Seeding" => Ok(TaskState::Seeding),
        "WaitingAuth" => Ok(TaskState::WaitingAuth),
        "ExpiredUrl" => Ok(TaskState::ExpiredUrl),
        "Completed" => Ok(TaskState::Completed),
        "Failed" => Ok(TaskState::Failed),
        "Cancelled" => Ok(TaskState::Cancelled),
        other => Err(OmniError::Storage(format!(
            "unknown persisted TaskState: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use omnifetch_core::{ByteRange, TaskId, TaskState};

    use super::{SegmentRecord, StateStore, TaskRecord};

    #[test]
    fn task_and_segment_persistence_round_trips() {
        let store = StateStore::open_in_memory().expect("in-memory store");
        let task_id = TaskId::new();
        let record = TaskRecord {
            task_id,
            url: "https://example.com/archive.tar.gz".into(),
            output_path: "/tmp/archive.tar.gz".into(),
            state: TaskState::Downloading,
            total_bytes: Some(2048),
            etag: Some("\"abc\"".into()),
            last_modified: None,
        };
        store.upsert_task(&record).expect("upsert task");

        let segments = vec![
            SegmentRecord {
                segment_index: 0,
                range: ByteRange::new(0, 1024).expect("range 0"),
                downloaded_bytes: 512,
            },
            SegmentRecord {
                segment_index: 1,
                range: ByteRange::new(1024, 2048).expect("range 1"),
                downloaded_bytes: 0,
            },
        ];
        store
            .save_segments(task_id, &segments)
            .expect("save segments");
        store
            .update_segment_progress(task_id, 1, 256)
            .expect("update progress");
        store
            .update_task_state(task_id, TaskState::Paused)
            .expect("pause task");

        let loaded_task = store.get_task(task_id).expect("get task").expect("exists");
        assert_eq!(loaded_task.state, TaskState::Paused);
        assert_eq!(loaded_task.total_bytes, Some(2048));

        let loaded_segs = store.load_segments(task_id).expect("load segments");
        assert_eq!(loaded_segs.len(), 2);
        assert_eq!(loaded_segs[0].downloaded_bytes, 512);
        assert_eq!(loaded_segs[1].downloaded_bytes, 256);
    }
}
