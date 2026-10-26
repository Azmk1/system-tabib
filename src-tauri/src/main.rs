// No console window in release builds on Windows; keep it in debug for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    system_doctor_lib::run();
}
