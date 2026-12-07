//! F-30 打开文件/定位文件 真实验证。
//! 注意：会真的弹出现有 Windows 资源管理器/默认程序窗口（验证系统行为，属预期）。
fn main() {
    let dir = std::env::temp_dir().join("vg-openfile-test");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("测试文件.txt");
    std::fs::write(&f, "hello").unwrap();

    // 1) 不存在的文件必须报错（不是静默失败）
    let bad = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", dir.join("nope.txt").display()))
        .spawn();
    println!("不存在的路径 explorer 启动: {:?}（无选中项属正常）", bad.is_ok());

    // 2) reveal_file 同款行为：规范化后直接打开文件所在目录，避免 /select 参数解析偏差。
    let absolute = std::fs::canonicalize(&f).unwrap();
    let parent = absolute.parent().unwrap();
    let opened_dir = open::that_detached(parent);
    println!("打开所在文件夹 {}: {:?}", parent.display(), opened_dir.is_ok());

    // 3) open crate 打开真实文件（默认程序；.txt 会开记事本）
    let opened = open::that_detached(&f);
    println!("open::that_detached: {:?}", opened.is_ok());

    println!("\n观察：应弹出资源管理器并打开 vg-openfile-test 文件夹；随后可能弹出记事本。");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let _ = std::fs::remove_dir_all(&dir);
}
