//! 一键导入真实端到端验证（D-11）：假 Firefox profile → yt-dlp 导出 → 站点过滤 → DPAPI 加密存储 → 解密核对。
//! 用法：cargo run --example cookie_import_real

use opengrab_lib::cookies;

#[tokio::main]
async fn main() {
    // 1) 准备假 profile（数据为测试标记，非真实凭据）
    let tmp = std::env::temp_dir().join(format!("vg-ffprofile-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let db_path = tmp.join("cookies.sqlite");
    let _ = std::fs::remove_file(&db_path);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT, name TEXT, value TEXT,
         host TEXT, path TEXT, expiry INTEGER, lastAccessed INTEGER, creationTime INTEGER,
         isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0, sameSite INTEGER DEFAULT 0, schemaVersion INTEGER DEFAULT 5);",
    ).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let ins = "INSERT INTO moz_cookies (originAttributes,name,value,host,path,expiry,lastAccessed,creationTime,isSecure,isHttpOnly,sameSite) VALUES ('',?,?,?,?,?,?,?,1,0,0)";
    conn.execute(ins, rusqlite::params!["SESSDATA", "vgtest-sess", ".bilibili.com", "/", now + 2592000, now, now]).unwrap();
    conn.execute(ins, rusqlite::params!["bili_jct", "vgtest-jct", ".bilibili.com", "/", now + 2592000, now, now]).unwrap();
    conn.execute(ins, rusqlite::params!["SID", "vgtest-yt-should-not-leak", ".youtube.com", "/", now + 2592000, now, now]).unwrap();
    drop(conn);
    println!("1) 假 profile: {}", tmp.display());

    // 2) yt-dlp 导出到临时文件
    let engine = opengrab_lib::engine::ytdlp::YtdlpEngine::new(
        std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap()).join("VideoGrabber/engine/yt-dlp.exe"),
        vec![],
        None,
        None,
    );
    let snapshot = std::env::temp_dir().join(format!("vg-cookie-snap-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&snapshot);
    engine
        .export_browser_cookies("firefox", Some(tmp.to_str().unwrap()), "https://www.bilibili.com/", &snapshot)
        .await
        .expect("导出失败");
    let raw = std::fs::read_to_string(&snapshot).unwrap();
    let _ = std::fs::remove_file(&snapshot);
    println!("2) 快照导出: {} 字节, 含 bilibili 行 {} / youtube 行 {}", 
        raw.len(),
        raw.lines().filter(|l| l.contains("bilibili")).count(),
        raw.lines().filter(|l| l.contains("youtube")).count());

    // 3) 站点过滤（跨站隔离）
    let filtered = cookies::filter_netscape_by_site(&raw, &cookies::site_domains("bilibili")).expect("过滤失败");
    assert!(filtered.contains("vgtest-sess"), "SESSDATA 应保留");
    assert!(!filtered.contains("vgtest-yt"), "YouTube Cookie 不得泄露进 B 站档案");
    println!("3) 站点过滤: 保留 {} 条，youtube 泄露={}", 
        filtered.lines().filter(|l| !l.starts_with('#')).count(),
        filtered.contains("vgtest-yt"));

    // 4) DPAPI 加密存储 + 解密核对
    let root = tmp.join("store");
    cookies::store_cookies(&root, "bilibili", &filtered).expect("加密存储失败");
    let on_disk = std::fs::read(cookies::cookie_store_path(&root, "bilibili")).unwrap();
    assert!(!String::from_utf8_lossy(&on_disk).contains("vgtest-sess"), "落盘必须是密文");
    let recovered = cookies::temp_decrypt(&root, "bilibili").expect("解密失败");
    let content = std::fs::read_to_string(&recovered).unwrap();
    cookies::cleanup_temp_cookies(&recovered);
    assert!(content.contains("vgtest-sess"));
    println!("4) 加密存储+解密核对: 密文不含明文 ✓, 解密还原 {} 字节 ✓", content.len());

    let _ = std::fs::remove_dir_all(&tmp);
    println!("\n一键导入端到端：全部通过");
}
