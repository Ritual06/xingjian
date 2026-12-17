// Windows 发行版不弹出附带控制台窗口
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    qwen_desktop_companion_lib::run()
}
