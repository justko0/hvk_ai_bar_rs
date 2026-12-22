use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;

pub struct Guard{
    ui:Option<IUIAutomation>,
    previous:Option<IUIAutomationElement>,
    initialized:bool,
}
impl Guard {
    pub fn new()->Self {
        unsafe {
            let initialized=CoInitializeEx(None,COINIT_MULTITHREADED).is_ok();
            let ui=if initialized {CoCreateInstance(&CUIAutomation,None,CLSCTX_INPROC_SERVER).ok()}else{None};
            Self{ui,previous:None,initialized}
        }
    }
    fn safe_element(&self)->Option<IUIAutomationElement>{
        unsafe{
            let e=self.ui.as_ref()?.GetFocusedElement().ok()?;
            if e.CurrentIsPassword().ok()?.as_bool(){return None}
            Some(e)
        }
    }
    pub fn allowed(&self)->bool{self.safe_element().is_some()}
    pub fn changed(&mut self,browser:bool)->Option<bool>{
        let previous=self.previous.take();
        let e=self.safe_element()?;
        if !browser{return Some(false)}
        let same=previous.as_ref().is_some_and(|old|unsafe{
            self.ui.as_ref().and_then(|ui|ui.CompareElements(old,&e).ok()).is_some_and(|b|b.as_bool())
        });
        self.previous=Some(e);
        Some(!same)
    }
}
impl Drop for Guard{
    fn drop(&mut self){
        self.previous=None;self.ui=None;
        if self.initialized {unsafe{CoUninitialize()}}
    }
}
