use super::{AppShared,InputEvent,SHARED,wide,set_status};
use crate::config::{self,Config};
use windows_sys::Win32::{Foundation::*,UI::WindowsAndMessaging::*,System::LibraryLoader::GetModuleHandleW,Graphics::Gdi::{GetStockObject,DEFAULT_GUI_FONT}};
use std::{ptr,sync::{Arc,atomic::Ordering},thread};

unsafe fn field(h:HWND,id:i32)->String{
    let mut b=[0u16;4096];
    let n=GetWindowTextW(GetDlgItem(h,id),b.as_mut_ptr(),b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize]).trim().into()
}
unsafe fn checked(h:HWND,id:i32)->bool{SendMessageW(GetDlgItem(h,id),0xf0,0,0)==1}
unsafe fn note(h:HWND,s:&str){MessageBoxW(h,wide(s).as_ptr(),wide("HVK AI Bar").as_ptr(),MB_OK);}
fn model(s:&str)->bool{!s.is_empty() && s.len()<100 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"._-".contains(&b))}
unsafe fn values(h:HWND,mut c:Config)->Result<Config,&'static str>{
    c.gemini_api_key=field(h,11);c.groq_api_key=field(h,13);
    c.gemini_model=field(h,12);c.groq_model=field(h,14);
    if !model(&c.gemini_model)||!model(&c.groq_model){return Err("Перевір назви моделей")}
    let num=|id,lo,hi|field(h,id).parse::<usize>().ok().filter(|v|*v>=lo&&*v<=hi).ok_or("Число поза вказаними межами");
    c.num_suggestions=num(15,3,5)?;
    if c.num_suggestions==4{return Err("Вибери 3 або 5 підказок")}
    c.bar_height=num(16,28,72)? as i32;
    c.min_prefix=num(17,1,4)?;
    c.threshold=num(18,0,100)?;
    c.opacity=num(19,100,255)? as u8;
    c.accent=u32::from_str_radix(&field(h,20),16).ok().filter(|x|*x<=0xffffff).ok_or("Колір у форматі RRGGBB")?;
    c.exclude=field(h,21).to_lowercase();
    c.mic=num(22,0,128)? as u32;
    c.corrections=checked(h,31);c.offline=checked(h,32);
    c.smart_punct=checked(h,33);c.learn_enabled=checked(h,34);
    if c.gemini_api_key.is_empty(){c.gemini_enabled=false;}
    Ok(c)
}
fn test(name:&str,key:&str,model:&str)->String{
    if key.is_empty(){return format!("{name} — ключ відсутній")}
    let agent=ureq::AgentBuilder::new().redirects(0).timeout(std::time::Duration::from_secs(7)).build();
    let req=if name=="Google" {
        agent.get(&format!("https://generativelanguage.googleapis.com/v1beta/models/{model}")).set("x-goog-api-key",key)
    }else{
        agent.get(&format!("https://api.groq.com/openai/v1/models/{model}")).set("Authorization",&format!("Bearer {key}"))
    };
    let result=match req.call(){
        Ok(r) if r.status()==200=>"модель доступна".into(),
        Err(ureq::Error::Status(429,_))=>"ліміт запитів".into(),
        Err(ureq::Error::Status(n,_))=>format!("HTTP {n}"),
        _=>"немає з’єднання".into()
    };
    format!("{name} — {result}")
}
unsafe extern "system" fn proc(h:HWND,msg:u32,w:WPARAM,l:LPARAM)->LRESULT{
    if msg==WM_DESTROY{PostQuitMessage(0);return 0}
    if msg==WM_COMMAND && w>>16==0 {
        let id=w&65535;
        if id==42{DestroyWindow(h);return 0}
        if id==40||id==41{
            let Some(sh)=SHARED.get() else{return 0};
            let old=sh.cfg.lock().unwrap_or_else(|e|e.into_inner()).clone();
            let c=match values(h,old.clone()){Ok(c)=>c,Err(e)=>{note(h,e);return 0}};
            if id==41{
                thread::spawn(move||{
                    let a=test("Google",&c.gemini_api_key,&c.gemini_model);
                    let b=test("Groq",&c.groq_api_key,&c.groq_model);
                    note(0,&format!("{a}\n{b}"));
                });
                return 0
            }
            if !c.offline && (old.offline||c.groq_api_key!=old.groq_api_key) && !c.groq_api_key.is_empty() &&
                MessageBoxW(h,wide("За натисканням мікрофона запис надсилатиметься до Groq. Дозволити?").as_ptr(),wide("Голос").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{return 0}
            if config::save_config(&c).is_err(){note(h,"Не вдалося записати конфігурацію або ключі");return 0}
            for (name,before,after) in [("Gemini",&old.gemini_api_key,&c.gemini_api_key),("Groq",&old.groq_api_key,&c.groq_api_key)]{
                if !before.is_empty() && after.is_empty() && config::vault::store(name,"").is_err(){note(h,"Не вдалося видалити ключ");return 0}
            }
            let _=sh.tx.send(InputEvent::Apply(c));
            DestroyWindow(h);return 0
        }
    }
    DefWindowProcW(h,msg,w,l)
}
unsafe fn build_window(c:Config)->HWND{
        let inst=GetModuleHandleW(ptr::null());
        let class=wide("HvkOptionsV2");
        let mut wc:WNDCLASSW=std::mem::zeroed();
        wc.lpfnWndProc=Some(proc);wc.hInstance=inst;wc.lpszClassName=class.as_ptr();
        wc.hCursor=LoadCursorW(0,IDC_ARROW);wc.hbrBackground=16;
        RegisterClassW(&wc);
        let h=CreateWindowExW(WS_EX_TOPMOST,class.as_ptr(),wide("HVK AI Bar   •   Налаштування").as_ptr(),WS_CAPTION|WS_SYSMENU|WS_MINIMIZEBOX,CW_USEDEFAULT,CW_USEDEFAULT,620,582,0,0,inst,ptr::null());
        if h!=0{
            let add=|cls:&str,label:&str,id:i32,x,y,width,style:u32|{
                let ctrl=CreateWindowExW(0,wide(cls).as_ptr(),wide(label).as_ptr(),WS_VISIBLE|WS_CHILD|style,x,y,width,24,h,id as isize,inst,ptr::null());
                SendMessageW(ctrl,WM_SETFONT,GetStockObject(DEFAULT_GUI_FONT) as usize,1);ctrl
            };
            for (i,(label,v)) in [
                ("Ключ Gemini",c.gemini_api_key),("Модель Gemini",c.gemini_model),
                ("Ключ Groq",c.groq_api_key),("Модель Groq",c.groq_model),
                ("Кількість підказок • 3 або 5",c.num_suggestions.to_string()),
                ("Висота панелі • 28–72",c.bar_height.to_string()),
                ("Початок підказок • 1–4 літери",c.min_prefix.to_string()),
                ("Поріг для Gemini • 0–100 %",c.threshold.to_string()),
                ("Непрозорість • 100–255",c.opacity.to_string()),
                ("Акцент • RRGGBB",format!("{:06X}",c.accent)),
                ("Винятки • app.exe;other.exe",c.exclude),
                ("Мікрофон • 0 автоматично, 1–128",c.mic.to_string())
            ].into_iter().enumerate(){
                let y=14+i as i32*31;
                add("STATIC",label,0,16,y+3,245,0);
                let edit=add("EDIT",&v,11+i as i32,265,y,318,WS_BORDER|WS_TABSTOP|128|if i==0||i==2{32}else{0});
                SendMessageW(edit,0xc5,2048,0);
            }
            for (i,(label,b)) in [("Підказувати виправлення",c.corrections),("Голос офлайн • whisper.cpp",c.offline),("Розумна пунктуація",c.smart_punct),("Персональне навчання",c.learn_enabled)].into_iter().enumerate(){
                let ctrl=add("BUTTON",label,31+i as i32,16+(i%2) as i32*292,391+(i/2) as i32*28,278,WS_TABSTOP|3);
                SendMessageW(ctrl,0xf1,b as usize,0);
            }
            add("STATIC","Перевірка API звертається до Google та Groq без тексту й аудіо.",0,16,453,570,0);
            add("BUTTON","Перевірити API",41,16,492,162,WS_TABSTOP);
            add("BUTTON","Скасувати",42,300,492,125,WS_TABSTOP);
            add("BUTTON","Зберегти",40,436,492,145,WS_TABSTOP);
        }
        h
}
pub fn open(sh:Arc<AppShared>){
    if sh.voice.is_recording()||sh.dl_busy.load(Ordering::Acquire){set_status(&sh,Some("Заверш поточну операцію".into()),3);return}
    if sh.editing.swap(true,Ordering::AcqRel){return}
    if sh.suspended.swap(true,Ordering::AcqRel){sh.editing.store(false,Ordering::Release);return}
    let _=sh.tx.send(InputEvent::ResetHistory);
    thread::spawn(move||unsafe{
        let c=sh.cfg.lock().unwrap_or_else(|e|e.into_inner()).clone();
        let h=build_window(c);
        if h!=0{
            ShowWindow(h,SW_SHOW);
            let mut m:MSG=std::mem::zeroed();
            while GetMessageW(&mut m,0,0,0)>0{if IsDialogMessageW(h,&m)==0{TranslateMessage(&m);DispatchMessageW(&m);}}
        }
        sh.mods_down.store(0,Ordering::Release);
        sh.editing.store(false,Ordering::Release);
        sh.suspended.store(false,Ordering::Release);
    });
}
#[test] fn model_names(){assert!(model("gemini-3.5-flash-lite"));assert!(!model("../bad?x"));}

#[test]
fn native_dialog_roundtrip(){
    unsafe{
        let h=build_window(Config::default());
        assert_ne!(h,0);
        for id in (11..=22).chain(31..=34).chain(40..=42){assert_ne!(GetDlgItem(h,id),0,"field {id}");}
        for id in [11,13]{assert_ne!(GetWindowLongW(GetDlgItem(h,id),GWL_STYLE)&32,0);}
        let c=values(h,Config::default()).unwrap();
        assert_eq!(c.min_prefix,2);
        assert!(c.learn_enabled && c.corrections && !c.offline);
        SetWindowTextW(GetDlgItem(h,15),wide("4").as_ptr());
        assert!(values(h,c).is_err());
        DestroyWindow(h);
    }
}
