use std::cell::Cell;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;

pub struct Guard {
    ui: Option<IUIAutomation>,
    cache: Cell<Option<(bool, Instant)>>,
}

impl Guard {
    pub fn new() -> Self {
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return Self { ui: None, cache: Cell::new(None) };
            }
            Self {
                ui: CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok(),
                cache: Cell::new(None),
            }
        }
    }

    pub fn allowed(&self) -> bool {
        let now = Instant::now();
        if let Some((ok, ts)) = self.cache.get() {
            if now.duration_since(ts) < Duration::from_millis(120) {
                return ok;
            }
        }
        let ok = unsafe {
            self.ui
                .as_ref()
                .and_then(|ui| ui.GetFocusedElement().ok())
                .and_then(|e| e.CurrentIsPassword().ok())
                .map(|b| !b.as_bool())
                .unwrap_or(false)
        };
        self.cache.set(Some((ok, now)));
        ok
    }
}
