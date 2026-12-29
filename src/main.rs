#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adaptive;
mod ai;
mod archive;
mod capture;
mod config;
mod dict_dl;
mod focus;
mod local_ai;
mod overlay;
mod predictor;
mod privacy;
mod quality;
mod router;
mod text;
mod vault;
mod voice;
mod win_hvk;

use std::fs;
use std::panic;
use std::path::Path;

use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

fn show_error(msg: &str) {
    let text = win_hvk::wide(msg);
    let title = win_hvk::wide("HVK AI Bar");
    unsafe {
        MessageBoxW(0, text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

// A named kernel object exists for the lifetime of the process, including startup.
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attributes: *const core::ffi::c_void, owner: i32, name: *const u16) -> isize;
}
struct Instance(isize);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
fn main() {
    let name = win_hvk::wide("Local\\HVK_AI_Bar_Single_Instance_v1");
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    if mutex == 0 {
        show_error("Не вдалося запустити захист від повторного запуску");
        return;
    }
    let _instance = Instance(mutex);
    if err == 183 {
        return;
    }
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    panic::set_hook(Box::new(|info| {
        let log_path = config::base_dir().join("crash.log");
        let _ = fs::write(log_path, format!("{info}\n"));
    }));

    let mut cfg = config::load_config();
    let has_valid_dict = (!cfg.ua_dict_path.is_empty() && Path::new(&cfg.ua_dict_path).is_file())
        || (!cfg.en_dict_path.is_empty() && Path::new(&cfg.en_dict_path).is_file());

    if !has_valid_dict {
        let target_dir = config::base_dir();
        match dict_dl::download_and_build_best_dict(&target_dir, |_| {}) {
            Ok(res) => {
                if !res.uk_path.is_empty() {
                    cfg.ua_dict_path = res.uk_path;
                }
                if !res.en_path.is_empty() {
                    cfg.en_dict_path = res.en_path;
                }
                let _ = config::save_config(&cfg);
            }
            Err(err) => {
                show_error(&format!(
                    "Не вдалося завантажити словники:\n{err}\nПеревірте інтернет або вкажіть шлях у config.ini."
                ));
                return;
            }
        }
    }

    let pred = predictor::SwiftPredictor::new_with_profile(
        &cfg.ua_dict_path,
        &cfg.en_dict_path,
        &cfg.profile,
    );
    if let Err(err) = overlay::run(cfg, pred) {
        show_error(&format!("Помилка запуску HVK AI Bar:\n{err}"));
    }
}
