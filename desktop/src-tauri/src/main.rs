// 防止 Windows 附加控制台窗口（release）；入口保持极薄。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    opengrab_lib::run()
}
