use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;

pub struct Guard(Option<IUIAutomation>);
impl Guard {
    pub fn new() -> Self {
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() { return Self(None); }
            Self(CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok())
        }
    }
    pub fn allowed(&self) -> bool {
        unsafe {
            self.0.as_ref().and_then(|ui| ui.GetFocusedElement().ok())
                .and_then(|e| e.CurrentIsPassword().ok())
                .map(|b| !b.as_bool()).unwrap_or(false)
        }
    }
}
