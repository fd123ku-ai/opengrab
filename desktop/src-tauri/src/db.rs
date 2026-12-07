//! SQLite 存储层（tech-design 4.5）：tasks 与 settings 两张表。
//!
//! rusqlite 的 Connection 不是 Sync，用 Mutex 包一层；只暴露领域方法，不暴露连接本身。
//! Cookie 永不入库（硬性规则），只存引用路径（M3 的 cookies.rs 管理）。

use crate::error::{AppError, ErrorCode};
use crate::transcript::types::TranscriptTask;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

/// 任务状态机（契约状态，PRD 数据模型）：pending → running → (paused|done|failed|canceled)；failed → pending（重试）
pub const STATE_PENDING: &str = "pending";
pub const STATE_RUNNING: &str = "running";
pub const STATE_PAUSED: &str = "paused";
pub const STATE_DONE: &str = "done";
pub const STATE_FAILED: &str = "failed";
pub const STATE_CANCELED: &str = "canceled";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub url: String,
    pub site: Option<String>,
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub cover: Option<String>,
    pub format_id: Option<String>,
    pub audio_only: bool,
    pub output_dir: Option<String>,
    /// 引擎报告的成品文件路径（完成后回填）
    pub output_path: Option<String>,
    pub state: String,
    pub progress: f64,
    pub total_bytes: Option<i64>,
    pub engine: Option<String>,
    pub error_code: Option<String>,
    pub error_msg: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

pub struct Db {
    conn: Mutex<Connection>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Db {
    pub fn open(path: &PathBuf) -> Result<Self, AppError> {
        let conn = Connection::open(path)
            .map_err(|e| AppError::new(ErrorCode::Disk, "无法打开本地数据库", e.to_string()))?;
        Self::init(conn)
    }

    /// 内存库（测试用）
    pub fn open_in_memory() -> Result<Self, AppError> {
        Self::init(Connection::open_in_memory().map_err(db_err)?)
    }

    fn init(conn: Connection) -> Result<Self, AppError> {
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS tasks (
              id TEXT PRIMARY KEY,
              url TEXT NOT NULL,
              site TEXT,
              title TEXT,
              uploader TEXT,
              cover TEXT,
              format_id TEXT,
              audio_only INTEGER NOT NULL DEFAULT 0,
              output_dir TEXT,
              output_path TEXT,
              state TEXT NOT NULL,
              progress REAL DEFAULT 0,
              total_bytes INTEGER,
              engine TEXT,
              error_code TEXT,
              error_msg TEXT,
              created_at INTEGER,
              finished_at INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks(state);
            CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT);
            CREATE TABLE IF NOT EXISTS transcript_tasks (
              id TEXT PRIMARY KEY,
              url TEXT NOT NULL,
              site TEXT,
              title TEXT,
              uploader TEXT,
              duration REAL,
              state TEXT NOT NULL,
              stage TEXT,
              source TEXT,
              txt_path TEXT,
              srt_path TEXT,
              error_code TEXT,
              error_msg TEXT,
              created_at INTEGER,
              finished_at INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_transcript_state ON transcript_tasks(state);
            "#,
        )
        .map_err(db_err)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    // ---------- tasks ----------

    pub fn insert_task(&self, t: &Task) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            r#"INSERT INTO tasks
               (id, url, site, title, uploader, cover, format_id, audio_only, output_dir, output_path,
                state, progress, total_bytes, engine, error_code, error_msg, created_at, finished_at)
               VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)"#,
            rusqlite::params![
                t.id, t.url, t.site, t.title, t.uploader, t.cover, t.format_id,
                t.audio_only as i64, t.output_dir, t.output_path, t.state, t.progress,
                t.total_bytes, t.engine, t.error_code, t.error_msg, t.created_at, t.finished_at,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_task_state(&self, id: &str, state: &str, finished: bool) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE tasks SET state=?2, finished_at=?3 WHERE id=?1",
            rusqlite::params![id, state, if finished { Some(now_ms()) } else { None }],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_task_progress(&self, id: &str, progress: f64, total_bytes: Option<i64>) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE tasks SET progress=?2, total_bytes=?3 WHERE id=?1",
            rusqlite::params![id, progress, total_bytes],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_task_meta(&self, id: &str, title: &str, uploader: &str, cover: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE tasks SET title=?2, uploader=?3, cover=?4 WHERE id=?1",
            rusqlite::params![id, title, uploader, cover],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn set_task_error(&self, id: &str, code: &str, msg: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE tasks SET error_code=?2, error_msg=?3 WHERE id=?1",
            rusqlite::params![id, code, msg],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn clear_task_error(&self, id: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE tasks SET error_code=NULL, error_msg=NULL WHERE id=?1",
            [id],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn set_task_output(&self, id: &str, path: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute("UPDATE tasks SET output_path=?2 WHERE id=?1", rusqlite::params![id, path])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn list_tasks(&self, include_all: bool) -> Result<Vec<Task>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn
            .prepare(if include_all {
                "SELECT * FROM tasks ORDER BY created_at DESC"
            } else {
                "SELECT * FROM tasks WHERE state IN ('pending','running','paused') ORDER BY created_at DESC"
            })
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], row_to_task)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn.prepare("SELECT * FROM tasks WHERE id=?1").map_err(db_err)?;
        let mut rows = stmt.query_map([id], row_to_task).map_err(db_err)?;
        match rows.next() {
            Some(r) => Ok(Some(r.map_err(db_err)?)),
            None => Ok(None),
        }
    }

    pub fn delete_task(&self, id: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute("DELETE FROM tasks WHERE id=?1", [id]).map_err(db_err)?;
        Ok(())
    }

    /// 应用启动恢复：running → paused（F-17；tech-design 4.4）。返回受影响任务数。
    pub fn recover_running_to_paused(&self) -> Result<usize, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let n = conn
            .execute("UPDATE tasks SET state='paused' WHERE state='running'", [])
            .map_err(db_err)?;
        Ok(n)
    }

    // ---------- transcript_tasks（v1.1 提取文案） ----------

    pub fn insert_transcript_task(&self, t: &TranscriptTask) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            r#"INSERT INTO transcript_tasks
               (id, url, site, title, uploader, duration, state, stage, source, txt_path, srt_path,
                error_code, error_msg, created_at, finished_at)
               VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)"#,
            rusqlite::params![
                t.id, t.url, t.site, t.title, t.uploader, t.duration, t.state, t.stage, t.source,
                t.txt_path, t.srt_path, t.error_code, t.error_msg, t.created_at, t.finished_at,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn get_transcript_task(&self, id: &str) -> Result<Option<TranscriptTask>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn.prepare("SELECT * FROM transcript_tasks WHERE id=?1").map_err(db_err)?;
        let mut rows = stmt.query_map([id], row_to_transcript_task).map_err(db_err)?;
        match rows.next() {
            Some(r) => Ok(Some(r.map_err(db_err)?)),
            None => Ok(None),
        }
    }

    /// 最近任务（默认 1 条）：用于界面恢复「最近一次文案提取」结果
    pub fn list_transcript_tasks(&self, limit: usize) -> Result<Vec<TranscriptTask>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn
            .prepare("SELECT * FROM transcript_tasks ORDER BY created_at DESC LIMIT ?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([limit as i64], row_to_transcript_task)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    /// 待执行任务（调度器 pump 用；不受最近 N 条限制，避免大量任务时饿死旧 pending）
    pub fn list_pending_transcript_tasks(&self) -> Result<Vec<TranscriptTask>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn
            .prepare("SELECT * FROM transcript_tasks WHERE state='pending' ORDER BY created_at")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], row_to_transcript_task)
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    }

    pub fn update_transcript_state(&self, id: &str, state: &str, stage: Option<&str>, finished: bool) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE transcript_tasks SET state=?2, stage=?3, finished_at=?4 WHERE id=?1",
            rusqlite::params![id, state, stage, if finished { Some(now_ms()) } else { None }],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn update_transcript_stage(&self, id: &str, stage: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute("UPDATE transcript_tasks SET stage=?2 WHERE id=?1", rusqlite::params![id, stage])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn update_transcript_result(&self, id: &str, source: &str, txt_path: &str, srt_path: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE transcript_tasks SET source=?2, txt_path=?3, srt_path=?4 WHERE id=?1",
            rusqlite::params![id, source, txt_path, srt_path],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn set_transcript_error(&self, id: &str, code: &str, msg: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "UPDATE transcript_tasks SET error_code=?2, error_msg=?3 WHERE id=?1",
            rusqlite::params![id, code, msg],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// 应用启动恢复：running → canceled（v1.1 不做 ASR 断点续传，中断任务由用户重新提取）。
    /// 返回受影响任务数。
    pub fn recover_transcripts_on_startup(&self) -> Result<usize, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let n = conn
            .execute(
                "UPDATE transcript_tasks SET state='canceled', error_code=NULL, error_msg=NULL, finished_at=?1 WHERE state='running'",
                rusqlite::params![now_ms()],
            )
            .map_err(db_err)?;
        Ok(n)
    }

    // ---------- settings ----------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        let mut stmt = conn.prepare("SELECT value FROM settings WHERE key=?1").map_err(db_err)?;
        let mut rows = stmt.query_map([key], |r| r.get::<_, String>(0)).map_err(db_err)?;
        Ok(rows.next().transpose().map_err(db_err)?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), AppError> {
        let conn = self.conn.lock().map_err(poison)?;
        conn.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            [key, value],
        )
        .map_err(db_err)?;
        Ok(())
    }
}

fn row_to_transcript_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptTask> {
    Ok(TranscriptTask {
        id: row.get("id")?,
        url: row.get("url")?,
        site: row.get("site")?,
        title: row.get("title")?,
        uploader: row.get("uploader")?,
        duration: row.get("duration")?,
        state: row.get("state")?,
        stage: row.get("stage")?,
        source: row.get("source")?,
        txt_path: row.get("txt_path")?,
        srt_path: row.get("srt_path")?,
        error_code: row.get("error_code")?,
        error_msg: row.get("error_msg")?,
        created_at: row.get("created_at")?,
        finished_at: row.get("finished_at")?,
    })
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get("id")?,
        url: row.get("url")?,
        site: row.get("site")?,
        title: row.get("title")?,
        uploader: row.get("uploader")?,
        cover: row.get("cover")?,
        format_id: row.get("format_id")?,
        audio_only: row.get::<_, i64>("audio_only")? != 0,
        output_dir: row.get("output_dir")?,
        output_path: row.get("output_path")?,
        state: row.get("state")?,
        progress: row.get("progress")?,
        total_bytes: row.get("total_bytes")?,
        engine: row.get("engine")?,
        error_code: row.get("error_code")?,
        error_msg: row.get("error_msg")?,
        created_at: row.get("created_at")?,
        finished_at: row.get("finished_at")?,
    })
}

fn db_err(e: rusqlite::Error) -> AppError {
    AppError::new(ErrorCode::Disk, "本地数据库操作失败", e.to_string())
}

fn poison<T>(_: T) -> AppError {
    AppError::new(ErrorCode::Unknown, "内部状态异常", "db mutex poisoned")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str) -> Task {
        Task {
            id: id.into(),
            url: "https://www.bilibili.com/video/BV1V6ho6cEQw".into(),
            site: Some("bilibili".into()),
            title: Some("《坦克模拟器-增强版》".into()),
            uploader: Some("马鹿blyat".into()),
            cover: None,
            format_id: None,
            audio_only: false,
            output_dir: Some("D:\\dl".into()),
            output_path: None,
            state: STATE_PENDING.into(),
            progress: 0.0,
            total_bytes: None,
            engine: Some("yt-dlp".into()),
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        }
    }

    #[test]
    fn 建表与插入查询() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        let t = db.get_task("t1").unwrap().unwrap();
        assert_eq!(t.title.as_deref(), Some("《坦克模拟器-增强版》"));
        assert_eq!(t.state, "pending");
        assert!(db.get_task("nope").unwrap().is_none());
    }

    #[test]
    fn 状态流转与进度() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        db.update_task_state("t1", STATE_RUNNING, false).unwrap();
        db.update_task_progress("t1", 0.42, Some(4669753)).unwrap();
        let t = db.get_task("t1").unwrap().unwrap();
        assert_eq!(t.state, "running");
        assert!((t.progress - 0.42).abs() < 1e-9);
        assert_eq!(t.total_bytes, Some(4669753));
        db.update_task_state("t1", STATE_DONE, true).unwrap();
        let t = db.get_task("t1").unwrap().unwrap();
        assert!(t.finished_at.is_some());
    }

    #[test]
    fn 错误信息写入() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        db.set_task_error("t1", "NEED_LOGIN", "该内容需要登录").unwrap();
        let t = db.get_task("t1").unwrap().unwrap();
        assert_eq!(t.error_code.as_deref(), Some("NEED_LOGIN"));
    }

    #[test]
    fn 启动恢复_running到paused() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        db.insert_task(&sample_task("t2")).unwrap();
        db.update_task_state("t1", STATE_RUNNING, false).unwrap();
        db.update_task_state("t2", STATE_DONE, true).unwrap();
        let n = db.recover_running_to_paused().unwrap();
        assert_eq!(n, 1);
        assert_eq!(db.get_task("t1").unwrap().unwrap().state, "paused");
        assert_eq!(db.get_task("t2").unwrap().unwrap().state, "done");
    }

    #[test]
    fn 删除任务() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        db.delete_task("t1").unwrap();
        assert!(db.get_task("t1").unwrap().is_none());
    }

    #[test]
    fn 设置读写() {
        let db = Db::open_in_memory().unwrap();
        assert!(db.get_setting("save_dir").unwrap().is_none());
        db.set_setting("save_dir", "D:\\dl").unwrap();
        db.set_setting("save_dir", "E:\\video").unwrap(); // 覆盖
        assert_eq!(db.get_setting("save_dir").unwrap().as_deref(), Some("E:\\video"));
    }

    #[test]
    fn 列表过滤() {
        let db = Db::open_in_memory().unwrap();
        db.insert_task(&sample_task("t1")).unwrap();
        db.insert_task(&sample_task("t2")).unwrap();
        db.update_task_state("t2", STATE_DONE, true).unwrap();
        assert_eq!(db.list_tasks(false).unwrap().len(), 1);
        assert_eq!(db.list_tasks(true).unwrap().len(), 2);
    }

    fn sample_transcript(id: &str) -> TranscriptTask {
        TranscriptTask {
            id: id.into(),
            url: "https://www.douyin.com/video/7683059861450984738".into(),
            site: Some("douyin".into()),
            title: Some("测试口播".into()),
            uploader: Some("测试作者".into()),
            duration: Some(1959.0),
            state: STATE_PENDING.into(),
            stage: None,
            source: None,
            txt_path: None,
            srt_path: None,
            error_code: None,
            error_msg: None,
            created_at: now_ms(),
            finished_at: None,
        }
    }

    #[test]
    fn 文案任务_建表插入查询与结果回填() {
        let db = Db::open_in_memory().unwrap();
        db.insert_transcript_task(&sample_transcript("tr1")).unwrap();
        let t = db.get_transcript_task("tr1").unwrap().unwrap();
        assert_eq!(t.title.as_deref(), Some("测试口播"));
        assert_eq!(t.state, "pending");
        assert!(db.get_transcript_task("nope").unwrap().is_none());

        db.update_transcript_state("tr1", STATE_RUNNING, Some("transcribing"), false).unwrap();
        db.update_transcript_stage("tr1", "saving").unwrap();
        db.update_transcript_result("tr1", "speech_recognition", "D:\\dl\\a.txt", "D:\\dl\\a.srt").unwrap();
        db.update_transcript_state("tr1", STATE_DONE, Some("completed"), true).unwrap();
        let t = db.get_transcript_task("tr1").unwrap().unwrap();
        assert_eq!(t.state, "done");
        assert_eq!(t.stage.as_deref(), Some("completed"));
        assert_eq!(t.source.as_deref(), Some("speech_recognition"));
        assert_eq!(t.txt_path.as_deref(), Some("D:\\dl\\a.txt"));
        assert!(t.finished_at.is_some());
    }

    #[test]
    fn 文案任务_错误写入与最近列表() {
        let db = Db::open_in_memory().unwrap();
        db.insert_transcript_task(&sample_transcript("tr1")).unwrap();
        db.set_transcript_error("tr1", "ASR_MODEL_MISSING", "模型未安装").unwrap();
        let t = db.get_transcript_task("tr1").unwrap().unwrap();
        assert_eq!(t.error_code.as_deref(), Some("ASR_MODEL_MISSING"));
        // 最近列表按创建时间倒序
        db.insert_transcript_task(&sample_transcript("tr2")).unwrap();
        let rows = db.list_transcript_tasks(1).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn 文案任务_启动恢复running到canceled() {
        let db = Db::open_in_memory().unwrap();
        db.insert_transcript_task(&sample_transcript("tr1")).unwrap();
        db.update_transcript_state("tr1", STATE_RUNNING, Some("transcribing"), false).unwrap();
        let n = db.recover_transcripts_on_startup().unwrap();
        assert_eq!(n, 1);
        let t = db.get_transcript_task("tr1").unwrap().unwrap();
        assert_eq!(t.state, "canceled");
        assert!(t.finished_at.is_some());
    }
}
