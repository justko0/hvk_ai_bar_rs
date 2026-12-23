use super::{AppShared,InputEvent,SHARED,wide,set_status};
use crate::config::{self,Config};
use windows_sys::Win32::{Foundation::*,UI::WindowsAndMessaging::*,System::LibraryLoader::GetModuleHandleW};
use std::{ptr,sync::{Arc,atomic::Ordering},thread};

unsafe fn field(h:HWND,id:i32)->String{
    let mut b=[0u16;4096];
    let n=GetWindowTextW(GetDlgItem(h,id),b.as_mut_ptr(),b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize]).trim().into()
}
unsafe fn checked(h:HWND,id:i32)->bool{GetWindowLongPtrW(GetDlgItem(h,id),GWLP_USERDATA)==1}
unsafe fn note(h:HWND,s:&str){MessageBoxW(h,wide(s).as_ptr(),wide("HVK AI Bar").as_ptr(),MB_OK);}
fn model(s:&str)->bool{!s.is_empty() && s.len()<100 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"._-".contains(&b))}
unsafe fn values(h:HWND,mut c:Config)->Result<Config,&'static str>{
    c.gemini_api_key=field(h,11);c.groq_api_key=field(h,13);
    c.gemini_model=field(h,12);c.groq_model=field(h,14);
    c.cf_account_id=field(h,23);c.cf_api_token=field(h,24);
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
    match msg{
        WM_PAINT=>{paint(h);return 0}
        WM_ERASEBKGND=>return 1,
        WM_DRAWITEM=>{if l!=0{draw(h,l);}return 1}
        WM_CTLCOLOREDIT=>{
            SetTextColor(w as isize,super::TEXT_COLOR);
            SetBkColor(w as isize,0x121214);
            return BRUSH.get()
        }
        WM_TIMER=>{hover(h);return 0}
        WM_LBUTTONDOWN if ((l>>16)&65535)<px(80) as isize=>{
            SendMessageW(h,WM_NCLBUTTONDOWN,2,0);return 0
        }
        WM_DESTROY=>{
            KillTimer(h,1);PostQuitMessage(0);return 0
        }
        WM_NCDESTROY=>{
            for obj in [EDIT_FONT.replace(0),BRUSH.replace(0)]{
                if obj!=0{DeleteObject(obj);}
            }
        }
        WM_COMMAND if w>>16==0x300=>{
            DIRTY.set(true);refresh(h);return 0
        }
        WM_COMMAND if matches!(w>>16,0x100|0x200)=>{
            InvalidateRect(h,ptr::null(),0);return 0
        }
        _=>{}
    }
    if msg==WM_COMMAND && w>>16==0 {
        let id=w&65535;
        if (200..207).contains(&id){switch(h,id-200);return 0}
        if (31..=34).contains(&id){
            let b=GetDlgItem(h,id as i32);
            SetWindowLongPtrW(b,GWLP_USERDATA,(!checked(h,id as i32))as isize);
            DIRTY.set(true);refresh(h);return 0
        }
        if matches!(id,53|55|60..=64){
            let field_id=if id<60{15}else{20};
            SetWindowTextW(GetDlgItem(h,field_id),wide(&field(h,id as i32)).as_ptr());
            DIRTY.set(true);refresh(h);return 0
        }
        if matches!(id,2|42|43){DestroyWindow(h);return 0}
        if id>=1000{
            if PAUSED.get() && !matches!(id,1103|1102){note(h,"Спершу вимкни інкогніто в розділі «Приватність».");return 0}
            if DIRTY.get() && MessageBoxW(h,wide("Закрити налаштування без збереження й виконати дію?").as_ptr(),wide("Незбережені зміни").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{return 0}
            TASK.set(id as u32);
            DestroyWindow(h);return 0
        }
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
            for (name,before,after) in [("Gemini",&old.gemini_api_key,&c.gemini_api_key),("Groq",&old.groq_api_key,&c.groq_api_key),("Cloudflare",&old.cf_api_token,&c.cf_api_token)]{
                if !before.is_empty() && after.is_empty() && config::vault::store(name,"").is_err(){note(h,"Не вдалося видалити ключ");return 0}
            }
            let _=sh.tx.send(InputEvent::Apply(c));
            DestroyWindow(h);return 0
        }
    }
    DefWindowProcW(h,msg,w,l)
}

use super::{MENU_PROFILE,MENU_STATS,MENU_DOWNLOAD,MENU_RESET_MEM,MENU_AUTOSTART,MENU_OPEN_CFG,MENU_RELOAD,FOLDER,CHAT,EXPORT,IMPORT,GEMINI};
#[path="skin.rs"] mod skin;
use skin::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;

fn tab(id:i32)->Option<usize>{
    match id{
        15|17|31|33|34|53|55=>Some(0),
        16|19|20|60..=64=>Some(1),
        1001|1011..=1013|1099=>Some(2),
        11|12|13|14|18|22|23|24|32|41|1015|1105|1106=>Some(3),
        21|1103|1004|1017=>Some(4),
        1002|1005|1006|1014|1102|1104=>Some(5),
        _=>None
    }
}
unsafe fn switch(h:HWND,page:usize){
    PAGE.set(page);
    let mut ctrl=GetWindow(h,GW_CHILD);
    while ctrl!=0{
        let id=GetDlgCtrlID(ctrl);
        if let Some(t)=tab(id){
            ShowWindow(ctrl,if t==page && id!=15 {SW_SHOWNA}else{SW_HIDE});
        }
        ctrl=GetWindow(ctrl,GW_HWNDNEXT);
    }
    refresh(h);
}
unsafe fn build_window(c:Config)->HWND{
    PAGE.set(0);TASK.set(0);DIRTY.set(false);HOVER.set(0);
    let inst=GetModuleHandleW(ptr::null());
    let class=wide("HvkOptionsV3");
    let mut wc:WNDCLASSW=std::mem::zeroed();
    wc.lpfnWndProc=Some(proc);wc.hInstance=inst;wc.lpszClassName=class.as_ptr();
    wc.hCursor=LoadCursorW(0,IDC_ARROW);
    RegisterClassW(&wc);
    let mut pt=POINT{x:0,y:0};GetCursorPos(&mut pt);
    let monitor=MonitorFromPoint(pt,MONITOR_DEFAULTTONEAREST);
    let mut info:MONITORINFO=std::mem::zeroed();
    info.cbSize=std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(monitor,&mut info);
    let work=info.rcWork;
    let h=CreateWindowExW(WS_EX_TOPMOST|WS_EX_APPWINDOW,class.as_ptr(),wide("HVK AI Bar — Налаштування").as_ptr(),
        WS_POPUP|WS_CLIPCHILDREN|WS_SYSMENU,pt.x,pt.y,1,1,0,0,inst,ptr::null());
    if h==0{return 0}
    let available=((work.right-work.left-20) as f32/W as f32).min((work.bottom-work.top-20) as f32/H as f32);
    SCALE.set((GetDpiForWindow(h) as f32/96.0).min(available).max(0.65));
    SetWindowPos(h,HWND_TOPMOST,work.left+(work.right-work.left-px(W))/2,work.top+(work.bottom-work.top-px(H))/2,px(W),px(H),SWP_NOACTIVATE);
    let region=CreateRoundRectRgn(0,0,px(W)+1,px(H)+1,px(28),px(28));
    if SetWindowRgn(h,region,0)==0{DeleteObject(region);}
    EDIT_FONT.set(font(15,false,false));BRUSH.set(CreateSolidBrush(0x121214));
    let add=|id:i32,text:&str,x:i32,y:i32,w:i32,height:i32|{
        let edit=(11..=24).contains(&id);
        let style=if edit{128|if matches!(id,11|13|24){32}else{0}}else{11};
        let ctrl=CreateWindowExW(0,wide(if edit{"EDIT"}else{"BUTTON"}).as_ptr(),wide(text).as_ptr(),
            WS_CHILD|WS_TABSTOP|style|if tab(id).is_none(){WS_VISIBLE}else{0},
            px(x),px(y),px(w),px(height),h,id as isize,inst,ptr::null());
        SendMessageW(ctrl,WM_SETFONT,EDIT_FONT.get() as usize,0);
        if edit {SendMessageW(ctrl,0xc5,2048,0);}
        ctrl
    };
    for (i,(_,name,_)) in NAV.iter().enumerate(){add(200+i as i32,name,12,96+46*i as i32,180,42);}
    add(MENU_PROFILE as i32,if c.profile=="work"{"Робочий  ⇄"}else{"Особистий  ⇄"},12,590,180,38);
    add(43,"Закрити",W-52,18,32,32);
    let data=[c.gemini_api_key,c.gemini_model,c.groq_api_key,c.groq_model,
        c.num_suggestions.to_string(),c.bar_height.to_string(),c.min_prefix.to_string(),
        c.threshold.to_string(),c.opacity.to_string(),format!("{:06X}",c.accent),c.exclude,c.mic.to_string(),
        c.cf_account_id,c.cf_api_token];
    for page in 0..NAV.len(){
        for &(id,row,_) in fields(page){
            if page==3{
                let (fx,fy,fw)=match id{
                    11=>(COL1_X+8,310,COL_W-16),
                    12=>(COL2_X+8,310,COL_W-16),
                    13=>(COL1_X+8,368,COL_W-16),
                    14=>(COL2_X+8,368,COL_W-16),
                    23=>(COL1_X+8,426,COL_W-16),
                    24=>(COL2_X+8,426,COL_W-16),
                    18=>(COL1_X+8,516,94),
                    22=>(COL1_X+136,516,94),
                    _=>(COL1_X+8,310,COL_W-16),
                };
                add(id,&data[(id-11)as usize],fx,fy,fw,20);
            }else{
                let (x,w)=if id==21{(410,WIDTH-208)}else{(LEFT+WIDTH-100,76)};
                add(id,&data[(id-11)as usize],x,y(row)+15,w,22);
            }
        }
    }
    for (id,row,label,on) in [
        (31,2,"Підказувати виправлення",c.corrections),
        (33,3,"Розумна пунктуація",c.smart_punct),
        (34,4,"Навчатися під час набору",c.learn_enabled),
        (32,0,"Розпізнавати офлайн  ·  whisper.cpp",c.offline)
    ]{
        let (tx,tw,ty,th)=if id==32{(COL2_X,COL_W,492,34)}else{(LEFT,WIDTH,y(row),52)};
        let control=add(id,label,tx,ty,tw,th);
        SetWindowLongPtrW(control,GWLP_USERDATA,on as isize);
    }
    add(53,"3",LEFT+WIDTH-122,y(0)+9,50,34);add(55,"5",LEFT+WIDTH-66,y(0)+9,50,34);
    for (i,color) in COLORS.iter().enumerate(){add(60+i as i32,&format!("{color:06X}"),LEFT+WIDTH-305+i as i32*37,y(4)+10,32,32);}
    for (id,row,label) in [
        (MENU_DOWNLOAD,0,"Оновити український та англійський словники"),
        (CHAT,1,"Навчити з діалогу"),(EXPORT,2,"Експортувати пам’ять"),(IMPORT,3,"Імпортувати пам’ять"),
        (1099,4,"Відновити приховані слова"),
        (GEMINI,3,if c.gemini_enabled{"Вимкнути Gemini"}else{"Увімкнути Gemini"}),
        (41,4,"Перевірити ключі Gemini та Groq"),
        (1103,0,if PAUSED.get(){"Вимкнути інкогніто"}else{"Увімкнути інкогніто"}),
        (MENU_STATS,2,"Статистика прогнозів"),(MENU_RESET_MEM,4,"Скинути пам’ять профілю…"),
        (MENU_AUTOSTART,0,if config::is_autostart_enabled(){"Вимкнути автозапуск"}else{"Увімкнути автозапуск"}),
        (FOLDER,1,"Відкрити папку даних"),(MENU_OPEN_CFG,2,"Редагувати config.ini"),
        (MENU_RELOAD,3,"Перечитати параметри та словники"),(1102,4,"Діагностика"),
    ]{{
        let (bx,by,bw,bh)=match id{
            GEMINI=>(LEFT+16,222,190,28),
            41=>(LEFT+216,222,190,28),
            1102=>(LEFT,y(row),250,51),
            _=>(LEFT,y(row),WIDTH,51),
        };
        add(id as i32,label,bx,by,bw,bh);
    }}
    add(1104,"Збірки на GitHub",LEFT+260,y(4),WIDTH-260,51);
    add(1105,"Встановити офлайн-голос",COL2_X,532,COL_W,32);
    add(1106,"Статистика квот",LEFT+416,222,192,28);
    add(42,"Скасувати",W-278,590,118,38);add(40,"Зберегти",W-150,590,124,38);
    switch(h,if PAUSED.get(){4}else{0});
    DIRTY.set(false);
    SetTimer(h,1,60,None);
    h
}

pub fn open(sh:Arc<AppShared>){
    if sh.voice.is_recording()||sh.dl_busy.load(Ordering::Acquire){set_status(&sh,Some("Заверш поточну операцію".into()),3);return}
    if sh.editing.swap(true,Ordering::AcqRel){return}
    let paused=sh.suspended.swap(true,Ordering::AcqRel);
    sh.ai_req_id.fetch_add(1,Ordering::AcqRel);
    let _=sh.tx.send(InputEvent::ResetHistory);
    thread::spawn(move||unsafe{
        let c=sh.cfg.lock().unwrap_or_else(|e|e.into_inner()).clone();
        PAUSED.set(paused);
        let h=build_window(c);
        if h!=0{
            ShowWindow(h,SW_SHOW);
            SetForegroundWindow(h);
            SetFocus(GetDlgItem(h,200+PAGE.get() as i32));
            let mut m:MSG=std::mem::zeroed();
            while GetMessageW(&mut m,0,0,0)>0{
                if m.message==WM_KEYDOWN && m.wParam==27{DestroyWindow(h);continue}
                if IsDialogMessageW(h,&m)==0{TranslateMessage(&m);DispatchMessageW(&m);}
            }
        }
        sh.mods_down.store(0,Ordering::Release);
        sh.suspended.store(paused,Ordering::Release);
        sh.editing.store(false,Ordering::Release);
        if TASK.get()!=0{PostMessageW(sh.bar_hwnd.load(Ordering::Acquire),super::WM_PANEL_COMMAND,TASK.get() as usize,0);}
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
        for id in [1001,1002,1004,1005,1006,1011,1012,1013,1014,1015,1016,1017,1099,1102,1103,1104,1105,1106]{
            assert_ne!(GetDlgItem(h,id),0,"command {id}");
        }
        for page in 0..7{
            SendMessageW(h,WM_COMMAND,200+page,0);
            assert_eq!(PAGE.get(),page);
            for id in 11..=22{
                assert_eq!(GetWindowLongW(GetDlgItem(h,id),GWL_STYLE) as u32 & WS_VISIBLE!=0,tab(id)==Some(page)&&id!=15);
            }
        }
        switch(h,0);
        SendMessageW(h,WM_COMMAND,55,0);
        assert_eq!(field(h,15),"5");
        SendMessageW(h,WM_COMMAND,53,0);
        SendMessageW(h,WM_COMMAND,31,0);
        assert!(!checked(h,31));
        SendMessageW(h,WM_COMMAND,31,0);
        let c=values(h,Config::default()).unwrap();
        assert_eq!(c.min_prefix,2);
        assert!(c.learn_enabled && c.corrections && !c.offline);
        SetWindowTextW(GetDlgItem(h,15),wide("4").as_ptr());
        assert!(values(h,c).is_err());
        DestroyWindow(h);
    }
}
