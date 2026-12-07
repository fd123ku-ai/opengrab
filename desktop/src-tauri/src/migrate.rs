//! 旧数据目录 → 新数据目录的 `tasks.db` 安全迁移（backlog §3.8）。
//!
//! 背景（2026-10-02 事故）：旧实现按文件名逐个复制 `tasks.db / -wal / -shm`，
//! 会把与主库不匹配的陈旧 WAL 带进新目录——SQLite 恢复时旧 WAL 帧按页号遮蔽
//! 较新的主库页，读视图回退到旧快照（历史「丢失」），还可能留下索引不同步。
//!
//! 核心难点：**SQLite 无法从文件结构上区分「含未合并事务的有效 WAL」和「主库
//! 在其后又被直接写过、WAL 已过时」**——两种情况下恢复逻辑都照单全收，无法只
//! 靠文件特征裁决谁更新。因此本实现采用 fail-safe 双候选方案：
//!
//! 1. legacy 原件全程只读，零写操作；所有工作都在目标目录内的隔离副本上进行；
//! 2. 无 WAL（不存在或 0 字节）时：单候选，复制主库与热回滚日志（如有），
//!    由 SQLite 完成崩溃恢复后 `VACUUM INTO` 出自包含单文件；
//! 3. 有 WAL 时生成两个候选：A = 主库+WAL 的正常恢复视图（SQLite 按 WAL 规则
//!    看到的逻辑库），B = 仅主库视图；两个候选各自过 `PRAGMA integrity_check`，
//!    再比较**应用层逻辑内容**（schema + tasks/settings 全部行）；
//! 4. 裁决：A==B → WAL 不影响最终视图，直接落位；**A 或 B 任一未通过
//!    `PRAGMA integrity_check` → 停止迁移**（不猜、不降级）；A、B 都健康但
//!    逻辑内容不同 → 返回 `AmbiguousWal` 语义错误并停止——宁可停止一次自动
//!    迁移，也不静默选一个可能丢数据的视图。文件 mtime 只作为日志诊断信息，
//!    **不参与任何丢弃/选择裁决**；
//! 5. `-shm` 永不复制（WAL-index 辅助文件，SQLite 自行重建）；任一步失败自动
//!    清理全部临时文件；目标 `tasks.db` 已存在时不覆盖（幂等）。

use crate::error::{AppError, ErrorCode};
use rusqlite::types::Value;
use rusqlite::OpenFlags;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 一次迁移的结果（调用方按结果记日志）
#[derive(Debug, PartialEq, Eq)]
pub enum TasksDbMigration {
    /// 已迁移完成
    Migrated,
    /// legacy 目录没有 tasks.db，无事可做
    NoLegacyDb,
    /// 目标 tasks.db 已存在，按约定不覆盖
    DestinationExists,
    /// 源与目标是同一目录
    SameDir,
}

/// 迁移 `legacy_dir/tasks.db` → `new_dir/tasks.db`（不含 engine/cookies 目录搬运）。
///
/// 幂等：迁移成功后再次调用会因目标已存在而返回 `DestinationExists`。
pub fn migrate_tasks_db(legacy_dir: &Path, new_dir: &Path) -> Result<TasksDbMigration, AppError> {
    let src_db = legacy_dir.join("tasks.db");
    if !src_db.is_file() {
        return Ok(TasksDbMigration::NoLegacyDb);
    }
    if legacy_dir == new_dir {
        return Ok(TasksDbMigration::SameDir);
    }
    let dest_db = new_dir.join("tasks.db");
    if dest_db.exists() {
        return Ok(TasksDbMigration::DestinationExists);
    }

    std::fs::create_dir_all(new_dir).map_err(io_err("创建目标数据目录失败"))?;

    // 上次异常退出可能残留本模块的临时文件（固定前缀命名空间，只可能是本模块创建的），
    // 在创建本轮临时文件之前安全清理，避免堆积
    cleanup_stale_temps(new_dir);

    // 暂存副本与候选产物都放在目标目录内（同一卷，rename 才是原子的）；
    // nonce 保证与既有文件以及并发调用不冲突。
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| AppError::new(ErrorCode::Disk, "系统时钟异常", e.to_string()))?
            .as_nanos()
    );
    let stage_a = new_dir.join(format!(".tasks.db.stagea-{nonce}"));
    let out_a = new_dir.join(format!(".tasks.db.canda-{nonce}"));
    let stage_b = new_dir.join(format!(".tasks.db.stageb-{nonce}"));
    let out_b = new_dir.join(format!(".tasks.db.candb-{nonce}"));

    let temps = Temps {
        stages: [stage_a.clone(), stage_b.clone()],
        sidecar_bases: [stage_a.clone(), stage_b.clone()],
        outputs: [out_a.clone(), out_b.clone()],
    };
    let result = migrate_via_stage(&src_db, &stage_a, &out_a, &stage_b, &out_b, &dest_db);
    // 成功时 out_a 已改名落位，其余临时产物清理；失败时全部清理（dest 在改名前始终不存在）
    let keep = result.is_ok();
    for stage in &temps.stages {
        let _ = std::fs::remove_file(stage);
    }
    for base in &temps.sidecar_bases {
        let _ = std::fs::remove_file(sidecar(base, "-journal"));
        let _ = std::fs::remove_file(sidecar(base, "-wal"));
    }
    for (i, out) in temps.outputs.iter().enumerate() {
        if !(keep && i == 0) {
            let _ = std::fs::remove_file(out);
        }
    }
    result
}

/// 临时产物集合（暂存副本 ×2、其 sidecar 基名 ×2、候选产物 ×2）
struct Temps {
    stages: [PathBuf; 2],
    sidecar_bases: [PathBuf; 2],
    outputs: [PathBuf; 2],
}

fn migrate_via_stage(
    src_db: &Path,
    stage_a: &Path,
    out_a: &Path,
    stage_b: &Path,
    out_b: &Path,
    dest_db: &Path,
) -> Result<TasksDbMigration, AppError> {
    // 1) 复制主库到候选 A 的暂存副本
    std::fs::copy(src_db, stage_a).map_err(io_err("复制 legacy tasks.db 失败"))?;
    // 热回滚日志必须跟随主库，SQLite 在副本上按崩溃语义回滚
    let src_journal = sidecar(src_db, "-journal");
    if src_journal.is_file() {
        std::fs::copy(&src_journal, sidecar(stage_a, "-journal"))
            .map_err(io_err("复制 legacy 回滚日志失败"))?;
    }

    // WAL 判定：文件存在且非空（0 字节 WAL 无任何帧，等价于无 WAL——这是结构
    // 事实而非内容启发式）
    let src_wal = sidecar(src_db, "-wal");
    let has_wal = src_wal.is_file() && std::fs::metadata(&src_wal).map(|m| m.len() > 0).unwrap_or(false);
    if has_wal {
        // mtime 仅作诊断日志，不作为任何裁决依据（§6）
        log::info!(
            "迁移诊断：legacy 存在 WAL（main mtime={:?}, wal mtime={:?}）；将生成双候选比较，mtime 不参与裁决",
            mtime_of(src_db),
            mtime_of(&src_wal)
        );
        std::fs::copy(&src_wal, sidecar(stage_a, "-wal")).map_err(io_err("复制 legacy WAL 失败"))?;
    }

    // 2) 候选 A：SQLite 正常恢复视图（含 WAL 未合并的已提交事务 / 热日志回滚）
    vacuum_into(stage_a, out_a)?;
    verify_integrity(out_a).map_err(|e| {
        migration_stopped(format!("候选 A（主库+WAL 恢复视图）integrity_check 未通过：{}", e.raw))
    })?;

    if has_wal {
        // 3) 候选 B：仅主库视图（明确不带 WAL / 回滚日志 / SHM）
        std::fs::copy(src_db, stage_b).map_err(io_err("复制候选 B 主库失败"))?;
        vacuum_into(stage_b, out_b)
            .map_err(|e| migration_stopped(format!("候选 B（仅主库视图）构建失败：{}", e.raw)))?;
        verify_integrity(out_b).map_err(|e| {
            migration_stopped(format!("候选 B（仅主库视图）integrity_check 未通过：{}", e.raw))
        })?;
        if candidates_diverge(out_a, out_b)? {
            // 4) 两个健康候选逻辑内容不同：本项目 schema（tasks/settings）没有可证明
            //    单调性的业务字段（行数/最大 id/文件大小都可能因 DELETE/UPDATE 误判），
            //    按 fail-safe 原则停止迁移，把裁决留给人工。mtime 只写入诊断信息。
            return Err(ambiguous(format!(
                "候选 A（主库+WAL 视图）与候选 B（仅主库视图）逻辑内容不一致；main mtime={:?}, wal mtime={:?}",
                mtime_of(src_db),
                mtime_of(&src_wal)
            )));
        }
        log::info!("迁移诊断：WAL 视图与仅主库视图逻辑一致，WAL 不影响最终数据");
    }

    // 5) 目标位置残留的孤儿 sidecar（有 -wal/-shm 却无主库）会遮蔽新库，先移除
    for ext in ["-wal", "-shm", "-journal"] {
        let orphan = sidecar(dest_db, ext);
        if orphan.is_file() {
            std::fs::remove_file(&orphan).map_err(io_err("清理目标孤儿 sidecar 失败"))?;
        }
    }

    // 6) 落盘持久化：候选文件 fsync 后再同目录改名（rename 原子，但内容需先落盘）
    fsync_file(out_a)?;
    std::fs::rename(out_a, dest_db).map_err(io_err("迁移产物落位失败"))?;
    Ok(TasksDbMigration::Migrated)
}

/// 异常退出残留的临时文件命名空间（与本模块生成的名字严格前缀匹配，不会误删其他文件）
const TEMP_PREFIXES: [&str; 4] = [
    ".tasks.db.stagea-",
    ".tasks.db.stageb-",
    ".tasks.db.canda-",
    ".tasks.db.candb-",
];

fn cleanup_stale_temps(new_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(new_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if TEMP_PREFIXES.iter().any(|p| name.starts_with(p)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// fsync 单个文件（FlushFileBuffers 需要写句柄，只读句柄在 Windows 上会失败）
fn fsync_file(p: &Path) -> Result<(), AppError> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(p)
        .map_err(io_err("打开迁移产物准备刷盘失败"))?
        .sync_all()
        .map_err(io_err("迁移产物刷盘失败"))
}

/// 自动迁移停止（任何原因）：destination 未创建、legacy 未改动、可重试
fn migration_stopped(details: String) -> AppError {
    AppError::new(
        ErrorCode::Disk,
        "自动迁移已停止以避免数据丢失（旧目录未改动，目标库未创建，下次启动将自动重试）",
        details,
    )
}

/// 打开暂存副本并 `VACUUM INTO` 生成自包含单文件；读取期间持有一致性快照，
/// 输出文件天然不含 -wal/-shm/-journal。目标路径已存在时 SQLite 报错，恰好兜住并发。
fn vacuum_into(stage_db: &Path, out: &Path) -> Result<(), AppError> {
    let conn = rusqlite::Connection::open(stage_db).map_err(db_err("打开暂存副本失败"))?;
    let sql = format!(
        "VACUUM INTO '{}'",
        out.display().to_string().replace('\'', "''")
    );
    let r = conn.execute_batch(&sql).map_err(db_err("VACUUM INTO 生成新库失败"));
    let _ = conn.close();
    r
}

/// 只读打开并执行 `PRAGMA integrity_check`，结果非 `ok` 即报错
fn verify_integrity(db: &Path) -> Result<(), AppError> {
    let conn = open_ro(db)?;
    let result: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(db_err("integrity_check 执行失败"))?;
    drop(conn);
    if result != "ok" {
        return Err(AppError::new(
            ErrorCode::Disk,
            "迁移产物完整性校验未通过",
            result,
        ));
    }
    Ok(())
}

/// 比较两个候选库的**应用层逻辑内容**（非文件字节）：
/// 1) sqlite_master 全量（schema 一致性，含表集合）；2) 对 schema 中每张用户表全列全行比较。
/// 返回 true 表示逻辑内容存在差异。
fn candidates_diverge(a: &Path, b: &Path) -> Result<bool, AppError> {
    let ca = open_ro(a)?;
    let cb = open_ro(b)?;
    let r = (|| {
        let schema_sql = "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name";
        let schema_a = dump_rows(&ca, schema_sql)?;
        if schema_a != dump_rows(&cb, schema_sql)? {
            return Ok(true);
        }
        // schema 已确认一致，逐表比较（rowid 序；本项目两张表均为普通 rowid 表）
        let tables = dump_rows(&ca, "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name");
        let tables = match tables {
            Ok(t) => t,
            Err(e) => return Err(e),
        };
        for row in &tables {
            let table = match &row[0] {
                Value::Text(name) => name.clone(),
                _ => continue,
            };
            let sql = format!(r#"SELECT * FROM "{table}" ORDER BY rowid"#);
            if dump_rows(&ca, &sql)? != dump_rows(&cb, &sql)? {
                return Ok(true);
            }
        }
        Ok(false)
    })();
    drop(ca);
    drop(cb);
    r
}

/// 全列读取整表（行内列序一致，整表 Vec 逐值比较）
fn dump_rows(conn: &rusqlite::Connection, sql: &str) -> Result<Vec<Vec<Value>>, AppError> {
    let mut stmt = conn.prepare(sql).map_err(db_err("读取候选库内容失败"))?;
    let cols = stmt.column_count();
    let rows = stmt
        .query_map([], |row| {
            (0..cols).map(|i| row.get::<_, Value>(i)).collect::<Result<Vec<_>, _>>()
        })
        .map_err(db_err("读取候选库内容失败"))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err("读取候选库内容失败"))
}

fn open_ro(db: &Path) -> Result<rusqlite::Connection, AppError> {
    rusqlite::Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(db_err("只读打开候选库失败"))
}

fn ambiguous(details: String) -> AppError {
    AppError::new(
        ErrorCode::Disk,
        "检测到主库与 WAL 视图冲突，自动迁移停止以避免数据丢失（旧目录未改动，目标库未创建，下次启动将自动重试）",
        details,
    )
}

fn sidecar(db: &Path, ext: &str) -> PathBuf {
    let mut name = db.file_name().expect("db 路径必有文件名").to_os_string();
    name.push(ext);
    db.with_file_name(name)
}

fn mtime_of(p: &Path) -> String {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .map(|t| format!("{:?}", t))
        .unwrap_or_else(|_| "unknown".to_string())
}

fn io_err(context: &'static str) -> impl Fn(std::io::Error) -> AppError {
    move |e| AppError::new(ErrorCode::Disk, context, e.to_string())
}

fn db_err(context: &'static str) -> impl Fn(rusqlite::Error) -> AppError {
    move |e| AppError::new(ErrorCode::Disk, context, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 每个测试独立的临时根目录（不依赖也绝不触碰真实 AppData）
    fn temp_root(tag: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "opengrab-migrate-test-{}-{}-{}-{tag}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cleanup(dir: &Path) {
        let _ = fs::remove_dir_all(dir);
    }

    /// 建一个 DELETE 模式、带 tasks 表并写入若干行的库（连接即关即落盘）
    fn seed(dir: &Path, titles: &[&str]) {
        let conn = Connection::open(dir.join("tasks.db")).unwrap();
        conn.execute_batch("CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT);").unwrap();
        for (i, t) in titles.iter().enumerate() {
            conn.execute("INSERT INTO tasks (id, title) VALUES (?1, ?2)", rusqlite::params![format!("t{i}"), t])
                .unwrap();
        }
        conn.close().unwrap();
    }

    /// 打开 WAL 模式连接并建表（autocheckpoint 关闭，便于把事务留在 WAL 里）
    fn open_wal(dir: &Path) -> Connection {
        let conn = Connection::open(dir.join("tasks.db")).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute_batch("CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, title TEXT);")
            .unwrap();
        conn
    }

    fn insert(conn: &Connection, id: &str, title: &str) {
        conn.execute("INSERT INTO tasks (id, title) VALUES (?1, ?2)", rusqlite::params![id, title])
            .unwrap();
    }

    fn read_titles(db: &Path) -> Vec<String> {
        let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let titles = {
            let mut stmt = conn.prepare("SELECT title FROM tasks ORDER BY id").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        conn.close().unwrap();
        titles
    }

    fn integrity(db: &Path) -> String {
        let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let r: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        conn.close().unwrap();
        r
    }

    fn read_bytes(p: &Path) -> Vec<u8> {
        fs::read(p).unwrap()
    }

    fn is_ambiguous(e: &AppError) -> bool {
        e.message.contains("WAL 视图冲突")
    }

    /// 断言目录里没有本模块的任何临时残留
    fn assert_no_temps(dir: &Path) {
        let leftovers: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| TEMP_PREFIXES.iter().any(|p| n.starts_with(p)))
            .collect();
        assert!(leftovers.is_empty(), "应无临时残留，实际：{leftovers:?}");
    }

    /// 把文件 mtime 拨回到 N 秒前（人工篡改时间戳，不改变任何数据库内容）
    fn set_mtime_ago(p: &Path, secs_ago: u64) {
        let f = fs::OpenOptions::new().append(true).open(p).unwrap();
        f.set_times(
            std::fs::FileTimes::new()
                .set_modified(SystemTime::now() - std::time::Duration::from_secs(secs_ago)),
        )
        .unwrap();
    }

    /// 构造 2026-10-02 事故现场：主库已演进到 R1+R2，-wal/-shm 是只含 R1 时代的旧快照
    fn build_stale_scene(legacy: &Path) {
        let conn = open_wal(legacy);
        insert(&conn, "t0", "r1");
        let stale_wal = fs::read(legacy.join("tasks.db-wal")).expect("R1 应当还在 WAL 里");
        let stale_shm = fs::read(legacy.join("tasks.db-shm")).ok();
        insert(&conn, "t1", "r2");
        // 主库前滚到 R1+R2，WAL 清空，连接干净关闭
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        conn.close().unwrap();
        // 回写旧快照 sidecar 并把 mtime 拨旧，复刻「主库新、WAL 旧」
        fs::write(legacy.join("tasks.db-wal"), &stale_wal).unwrap();
        if let Some(shm) = &stale_shm {
            fs::write(legacy.join("tasks.db-shm"), shm).unwrap();
        }
        set_mtime_ago(&legacy.join("tasks.db-wal"), 3600);
        if legacy.join("tasks.db-shm").is_file() {
            set_mtime_ago(&legacy.join("tasks.db-shm"), 3600);
        }
    }

    #[test]
    fn 只有主库时迁移成功() {
        let root = temp_root("main-only");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        seed(&legacy, &["a", "b"]);

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        assert!(new.join("tasks.db").is_file());
        assert!(!new.join("tasks.db-wal").exists());
        assert!(!new.join("tasks.db-shm").exists());
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["a", "b"]);
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn 有效未checkpoint的WAL停止迁移且数据不丢() {
        let root = temp_root("wal-uncheckpointed");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        let conn = open_wal(&legacy);
        insert(&conn, "t0", "only-in-wal");
        assert!(fs::metadata(legacy.join("tasks.db-wal")).unwrap().len() > 0);

        // fail-safe：A（主库+WAL）与 B（仅主库）内容不同且无可靠业务信号裁决 → 停止
        let before_main = read_bytes(&legacy.join("tasks.db"));
        let before_wal = read_bytes(&legacy.join("tasks.db-wal"));
        let err = migrate_tasks_db(&legacy, &new).unwrap_err();
        assert!(is_ambiguous(&err), "实际错误：{err:?}");

        // 不覆盖 destination；legacy 原件（含 WAL 中的已提交事务）一字节未动。
        // 注意比较必须在 conn.close() 之前——close 本身会 checkpoint 并删除 WAL。
        assert!(!new.join("tasks.db").exists());
        assert_eq!(read_bytes(&legacy.join("tasks.db")), before_main);
        assert_eq!(read_bytes(&legacy.join("tasks.db-wal")), before_wal);
        conn.close().unwrap();
        // 停止后不留任何临时文件，目标位置保持空缺（下次启动可重试）
        assert_no_temps(&new);
        cleanup(&root);
    }

    #[test]
    fn 人工修复后可重新迁移() {
        // AmbiguousWal 停止 → 人工移除陈旧 WAL（修复动作）→ 再次启动重试成功
        let root = temp_root("retry-after-fix");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        build_stale_scene(&legacy);

        assert!(is_ambiguous(&migrate_tasks_db(&legacy, &new).unwrap_err()));
        assert!(!new.join("tasks.db").exists());
        assert_no_temps(&new);

        // 人工处置：移除与主库不匹配的陈旧 WAL（等价于事故处置动作）
        fs::remove_file(legacy.join("tasks.db-wal")).unwrap();
        fs::remove_file(legacy.join("tasks.db-shm")).unwrap();

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["r1", "r2"]);
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn 上次异常退出的临时残留会被自动清理() {
        let root = temp_root("stale-temps");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&new).unwrap();
        seed(&legacy, &["a"]);
        // 模拟上次运行在 VACUUM/落位之间被强杀留下的临时产物（含带 sidecar 后缀的）
        fs::write(new.join(".tasks.db.stagea-123-456"), b"junk").unwrap();
        fs::write(new.join(".tasks.db.stagea-123-456-wal"), b"junk").unwrap();
        fs::write(new.join(".tasks.db.stageb-42-7"), b"junk").unwrap();
        fs::write(new.join(".tasks.db.canda-9-1"), b"junk").unwrap();
        fs::write(new.join(".tasks.db.candb-9-1-journal"), b"junk").unwrap();

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        assert_no_temps(&new);
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["a"]);
        cleanup(&root);
    }

    #[test]
    fn checkpoint后WAL仍有未合并事务时停止() {
        // WAL reset/reuse 场景：R1 已 checkpoint 合并，R2 提交后只存在 WAL 里
        let root = temp_root("wal-reuse");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        let conn = open_wal(&legacy);
        insert(&conn, "t0", "r1");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        insert(&conn, "t1", "r2");
        let err = migrate_tasks_db(&legacy, &new).unwrap_err();
        assert!(is_ambiguous(&err), "实际错误：{err:?}");
        conn.close().unwrap();
        assert!(!new.join("tasks.db").exists());
        cleanup(&root);
    }

    #[test]
    fn full_checkpoint后WAL空壳仍可自动迁移() {
        let root = temp_root("wal-empty");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        let conn = open_wal(&legacy);
        insert(&conn, "t0", "r1");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        // 0 字节 WAL 无任何帧 → 等价无 WAL，单候选直接迁移
        assert_eq!(fs::metadata(legacy.join("tasks.db-wal")).unwrap().len(), 0);
        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        conn.close().unwrap();
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["r1"]);
        assert!(!new.join("tasks.db-wal").exists());
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn main比wal新但wal含有效事务时仍停止() {
        let root = temp_root("mtime-vs-wal");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        let conn = open_wal(&legacy);
        insert(&conn, "t0", "r1");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        insert(&conn, "t1", "r2");
        // 人工把 main mtime 拨到 WAL 之后：mtime 关系不能成为丢弃 WAL 的依据
        set_mtime_ago(&legacy.join("tasks.db-wal"), 3600);
        let before_wal = read_bytes(&legacy.join("tasks.db-wal"));

        let err = migrate_tasks_db(&legacy, &new).unwrap_err();
        assert!(is_ambiguous(&err), "实际错误：{err:?}");
        assert!(!new.join("tasks.db").exists());
        // close 会 checkpoint 并删除 WAL，字节比较必须在其之前
        assert_eq!(read_bytes(&legacy.join("tasks.db-wal")), before_wal, "WAL 不得被丢弃或改动");
        conn.close().unwrap();
        cleanup(&root);
    }

    #[test]
    fn 人工篡改mtime不改变迁移结果() {
        for (tag, wal_ago) in [("mtime-main-newer", Some(3600u64)), ("mtime-wal-newer", None)] {
            let root = temp_root(tag);
            let (legacy, new) = (root.join("legacy"), root.join("new"));
            fs::create_dir_all(&legacy).unwrap();
            let conn = open_wal(&legacy);
            insert(&conn, "t0", "r1");
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
            insert(&conn, "t1", "r2");
            if let Some(ago) = wal_ago {
                set_mtime_ago(&legacy.join("tasks.db-wal"), ago);
            } else {
                // 反向：把 main 拨旧，让 WAL mtime 更新
                set_mtime_ago(&legacy.join("tasks.db"), 3600);
            }
            let err = migrate_tasks_db(&legacy, &new).unwrap_err();
            assert!(is_ambiguous(&err), "{tag} 实际错误：{err:?}");
            conn.close().unwrap();
            assert!(!new.join("tasks.db").exists());
            cleanup(&root);
        }
    }

    #[test]
    fn wal视图与main相同时自动迁移且不复制shm() {
        // PASSIVE checkpoint：帧已合并进主库但仍留在 WAL 文件里 → 两候选逻辑相同
        let root = temp_root("wal-merged");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        let conn = open_wal(&legacy);
        insert(&conn, "t0", "r1");
        conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);").unwrap();
        assert!(fs::metadata(legacy.join("tasks.db-wal")).unwrap().len() > 0, "前置：帧仍在 WAL 文件中");
        assert!(legacy.join("tasks.db-shm").is_file(), "前置：legacy 存在 SHM");

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        conn.close().unwrap();
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["r1"]);
        assert!(!new.join("tasks.db-wal").exists());
        assert!(!new.join("tasks.db-shm").exists(), "SHM 永不迁移");
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn 事故现场两个健康候选冲突返回AmbiguousWal() {
        let root = temp_root("stale-wal");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        build_stale_scene(&legacy);

        // A（主库+陈旧 WAL）= 只剩 r1 的旧视图（integrity ok）；B（仅主库）= r1+r2（integrity ok）。
        // 两者都健康但内容冲突，且无可靠业务信号裁决 → fail-safe 停止
        let before_main = read_bytes(&legacy.join("tasks.db"));
        let err = migrate_tasks_db(&legacy, &new).unwrap_err();
        assert!(is_ambiguous(&err), "实际错误：{err:?}");
        assert!(!new.join("tasks.db").exists(), "冲突时不得落位");
        assert_eq!(read_bytes(&legacy.join("tasks.db")), before_main, "legacy 不得被修改");
        assert_no_temps(&new);
        cleanup(&root);
    }

    #[test]
    fn 旧实现复现陈旧wal遮蔽缺陷() {
        let root = temp_root("old-impl-shadow");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        build_stale_scene(&legacy);

        // 旧实现逐文件复制（真实旧实现运行时目标目录已存在）→
        // 旧 WAL 帧遮蔽较新主库页，r2 不可见
        fs::create_dir_all(&new).unwrap();
        for name in ["tasks.db", "tasks.db-wal", "tasks.db-shm"] {
            let from = legacy.join(name);
            let to = new.join(name);
            if from.is_file() && !to.exists() {
                fs::copy(&from, &to).unwrap();
            }
        }
        assert!(new.join("tasks.db-wal").exists(), "旧实现会把 -wal 复制进新目录");
        assert_eq!(
            read_titles(&new.join("tasks.db")),
            vec!["r1"],
            "旧实现下旧 WAL 遮蔽真实数据——这正是 2026-10-02 事故的机制"
        );
        cleanup(&root);
    }

    #[test]
    fn 目标已存在时不覆盖() {
        let root = temp_root("dest-exists");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&new).unwrap();
        seed(&legacy, &["legacy-row"]);
        seed(&new, &["dest-row"]);

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::DestinationExists);
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["dest-row"], "既有库不能被动");
        assert!(!new.join("tasks.db-wal").exists());
        cleanup(&root);
    }

    #[test]
    fn 重复执行幂等() {
        let root = temp_root("idempotent");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        seed(&legacy, &["a"]);

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::DestinationExists);
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["a"]);
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn 目标只有孤儿sidecar时迁移并清理() {
        let root = temp_root("partial-dest");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&new).unwrap();
        seed(&legacy, &["a", "b"]);
        // 目标目录残留无主库的 -wal/-shm（半迁移/异常清理现场）
        fs::write(new.join("tasks.db-wal"), b"garbage").unwrap();
        fs::write(new.join("tasks.db-shm"), b"garbage").unwrap();

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        assert!(!new.join("tasks.db-wal").exists(), "孤儿 sidecar 必须移除，否则遮蔽新库");
        assert!(!new.join("tasks.db-shm").exists());
        assert_eq!(read_titles(&new.join("tasks.db")), vec!["a", "b"]);
        cleanup(&root);
    }

    #[test]
    fn legacy无主库时不产生任何文件() {
        let root = temp_root("no-legacy");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();
        // 只放 sidecar 没有主库：不算可迁移的库
        fs::write(legacy.join("tasks.db-wal"), b"orphan").unwrap();

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::NoLegacyDb);
        assert!(!new.join("tasks.db").exists());
        cleanup(&root);
    }

    #[test]
    fn 热回滚日志按崩溃语义回滚() {
        let root = temp_root("hot-journal");
        let (legacy, new) = (root.join("legacy"), root.join("new"));
        fs::create_dir_all(&legacy).unwrap();

        seed(&legacy, &["committed"]);
        let conn = Connection::open(legacy.join("tasks.db")).unwrap();
        // 显式事务不提交：-journal 在磁盘上存在，主库页处于半写状态
        conn.execute_batch("BEGIN; INSERT INTO tasks (id, title) VALUES ('t9', 'uncommitted');")
            .unwrap();
        assert!(legacy.join("tasks.db-journal").is_file(), "前置条件：热回滚日志在磁盘上");

        assert_eq!(migrate_tasks_db(&legacy, &new).unwrap(), TasksDbMigration::Migrated);
        conn.close().unwrap();

        assert_eq!(read_titles(&new.join("tasks.db")), vec!["committed"], "未提交事务必须被回滚");
        assert_eq!(integrity(&new.join("tasks.db")), "ok");
        cleanup(&root);
    }

    #[test]
    fn 同目录调用直接跳过() {
        let root = temp_root("same-dir");
        fs::create_dir_all(&root).unwrap();
        seed(&root, &["a"]);
        assert_eq!(migrate_tasks_db(&root, &root).unwrap(), TasksDbMigration::SameDir);
        cleanup(&root);
    }
}
