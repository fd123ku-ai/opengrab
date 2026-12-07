//! 浏览器探测真实验证：只探测可执行文件存在性，不读任何用户数据。
fn main() {
    let found = opengrab_lib::cookies::detect_installed_browsers();
    println!("检测到 {} 个浏览器:", found.len());
    for (id, label) in &found {
        println!("  - {label} ({id})");
    }
}
