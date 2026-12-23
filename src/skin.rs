use super::{field,checked,wide};
use super::super::{BG_COLOR,BTN_BG,BTN_HOVER,TEXT_COLOR,PAUSE_COLOR,AI_COLOR};
use windows_sys::Win32::{Foundation::*,Graphics::Gdi::*,UI::WindowsAndMessaging::*};
use std::cell::Cell;

pub const W:i32=784;
pub const H:i32=536;
pub const NAV:[(&str,&str,&str);6]=[
    ("\u{e765}","Підказки","Вибери, як клавіатура доповнює твої слова."),
    ("\u{e790}","Вигляд","Зміни вигляд панелі та переглянь результат."),
    ("\u{e82d}","Словники","Керуй словниками й пам’яттю поточного профілю."),
    ("\u{e720}","Голос і API","Ланцюжок: 1. Gemini → 2. Groq → 3. Cloudflare → 4. Офлайн."),
    ("\u{e72e}","Приватність","Визнач, у яких програмах підказки мають бути вимкнені."),
    ("\u{e713}","Система","Запуск, файли програми та діагностика."),
];
pub const COLORS:[u32;5]=[0x99ffcc,0x4fc3f7,0xc792ea,0xffbb82,0xff8fa3];
pub const BASE:u32=0x242424;
const SUB:u32=0xc1bbb7;
const EDGE:u32=0x454542;
const DARK:u32=0x191919;
thread_local!{
    pub static PAGE:Cell<usize>=const{Cell::new(0)};
    pub static SCALE:Cell<f32>=const{Cell::new(1.0)};
    pub static HOVER:Cell<HWND>=const{Cell::new(0)};
    pub static EDIT_FONT:Cell<isize>=const{Cell::new(0)};
    pub static BRUSH:Cell<isize>=const{Cell::new(0)};
    pub static TASK:Cell<u32>=const{Cell::new(0)};
    pub static PAUSED:Cell<bool>=const{Cell::new(false)};
    pub static DIRTY:Cell<bool>=const{Cell::new(false)};
}
pub fn px(n:i32)->i32{(n as f32*SCALE.get()).round() as i32}
pub fn rect(x:i32,y:i32,w:i32,h:i32)->RECT{RECT{left:px(x),top:px(y),right:px(x+w),bottom:px(y+h)}}
pub unsafe fn font(size:i32,bold:bool,icon:bool)->isize{
    CreateFontW(-px(size),0,0,0,if bold{600}else{400},0,0,0,1,0,0,5,0,
        wide(if icon{"Segoe MDL2 Assets"}else{"Segoe UI"}).as_ptr())
}
fn bgr(col:u32)->u32{col.swap_bytes()>>8}
unsafe fn accent(h:HWND)->u32{
    let n=u32::from_str_radix(&field(h,20),16).unwrap_or(0x99ffcc);
    let c=bgr(n);
    if luminosity(c)<75{bgr(0x99ffcc)}else{c}
}
fn luminosity(c:u32)->u32{((c&255)*3+((c>>8)&255)*6+((c>>16)&255))/10}
unsafe fn fill(dc:HDC,r:RECT,c:u32){
    let brush=CreateSolidBrush(c);
    FillRect(dc,&r,brush);DeleteObject(brush);
}
unsafe fn rounded(dc:HDC,r:RECT,c:u32,edge:u32,rad:i32){
    let pen=CreatePen(PS_SOLID,1,edge);
    let brush=CreateSolidBrush(c);
    let p=SelectObject(dc,pen);let b=SelectObject(dc,brush);
    RoundRect(dc,r.left,r.top,r.right,r.bottom,px(rad*2),px(rad*2));
    SelectObject(dc,p);SelectObject(dc,b);
    DeleteObject(pen);DeleteObject(brush);
}
unsafe fn label(dc:HDC,mut r:RECT,s:&str,c:u32,size:i32,weight:u8,center:bool){
    let f=font(size,weight==1,weight==2);
    let old=SelectObject(dc,f);
    SetBkMode(dc,1);SetTextColor(dc,c);
    let mut t=wide(s);
    DrawTextW(dc,t.as_mut_ptr(),-1,&mut r,DT_SINGLELINE|DT_VCENTER|DT_END_ELLIPSIS|DT_NOPREFIX|if center{DT_CENTER}else{0});
    SelectObject(dc,old);DeleteObject(f);
}
pub const LEFT:i32=232;
pub const WIDTH:i32=524;
pub fn y(i:i32)->i32{100+i*58}
pub fn voice_y(i:i32)->i32{88+i*36}

pub fn fields(page:usize)->&'static [(i32,i32,&'static str)]{
    match page{
        0=>&[(15,0,"Кількість підказок"),(17,1,"Починати з літер  ·  1–4")],
        1=>&[(16,2,"Висота панелі  ·  28–72 пкс"),(19,3,"Непрозорість  ·  100–255"),(20,4,"Акцент  ·  HEX")],
        3=>&[
            (11,0,"Ключ Gemini"),(12,1,"Модель Gemini"),(18,2,"Поріг для Gemini  ·  0–100 %"),
            (13,3,"Ключ Groq"),(14,4,"Модель Groq"),
            (23,5,"CF Account ID"),(24,6,"CF API Token"),
            (22,7,"Мікрофон"),
        ],
        4=>&[(21,1,"Винятки")],
        _=>&[]
    }
}

unsafe fn body(h:HWND,d:HDC){
    let a=accent(h);
    let page=PAGE.get();
    fill(d,rect(0,0,W,H),BASE);
    fill(d,rect(0,0,204,H),BG_COLOR);
    fill(d,rect(203,0,1,H),0x353535);
    rounded(d,rect(20,24,36,36),a,a,10);
    label(d,rect(20,24,36,36),"\u{e765}",DARK,21,2,true);
    label(d,rect(66,18,132,27),"HVK AI Bar",TEXT_COLOR,18,1,false);
    label(d,rect(67,43,128,18),"Налаштування",SUB,12,0,false);
    fill(d,rect(18,78,168,1),0x383838);
    label(d,rect(LEFT,20,440,35),NAV[page].1,TEXT_COLOR,25,1,false);
    label(d,rect(LEFT,58,WIDTH,22),NAV[page].2,SUB,14,0,false);
    for &(id,row,title) in fields(page){
        if page==3{
            let top=voice_y(row);
            if id==22{
                rounded(d,rect(LEFT+320,top,WIDTH-320,34),BTN_BG,0x383838,8);
                label(d,rect(LEFT+332,top,92,34),title,TEXT_COLOR,13,0,false);
                let focus=windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus()==GetDlgItem(h,id);
                rounded(d,rect(655,top+4,87,26),DARK,if focus{a}else{EDGE},6);
            }else if id==18{
                rounded(d,rect(LEFT,top,WIDTH,34),BTN_BG,0x383838,8);
                label(d,rect(LEFT+16,top,250,34),title,TEXT_COLOR,13,0,false);
                let focus=windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus()==GetDlgItem(h,id);
                rounded(d,rect(655,top+4,87,26),DARK,if focus{a}else{EDGE},6);
            }else{
                rounded(d,rect(LEFT,top,WIDTH,34),BTN_BG,0x383838,8);
                label(d,rect(LEFT+16,top,148,34),title,TEXT_COLOR,13,0,false);
                let focus=windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus()==GetDlgItem(h,id);
                rounded(d,rect(400,top+4,342,26),DARK,if focus{a}else{EDGE},6);
            }
        }else{
            let top=y(row);
            rounded(d,rect(LEFT,top,WIDTH,51),BTN_BG,0x383838,10);
            let long=matches!(id,11..=14|21);
            label(d,rect(LEFT+16,top,if long{148}else{296},51),title,TEXT_COLOR,15,0,false);
            if id!=15{
                let (x,w)=if long{(400,342)}else{(655,87)};
                let focus=windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus()==GetDlgItem(h,id);
                rounded(d,rect(x,top+8,w,35),DARK,if focus{a}else{EDGE},7);
            }
        }
    }
    if page==1{
        let n=if field(h,15)=="5"{5}else{3};
        let height=field(h,16).parse::<i32>().unwrap_or(38).clamp(28,72);
        let opacity=field(h,19).parse::<u32>().unwrap_or(255).clamp(100,255);
        let demo=if n==3{vec!["просто","привіт","приємно"]}else{vec!["проте","просто","привіт","приємно","прошу"]};
        rounded(d,rect(LEFT,100,WIDTH,109),BG_COLOR,EDGE,12);
        let w=(WIDTH-24)/n;
        for i in 0..n{
            let center=i==n/2;
            let r=rect(LEFT+12+w*i,154-height/2,w-3,height);
            let c=if center{0x3a3636}else{BTN_BG};
            let blend=|v:u32|{let mut out=0;for shift in [0,8,16]{out|=((((v>>shift)&255)*opacity+30*(255-opacity))/255)<<shift} out};
            rounded(d,r,blend(c),blend(c),5);
            let raw=field(h,20);
            label(d,r,demo[i as usize],blend(if center{bgr(u32::from_str_radix(&raw,16).unwrap_or(0x99ffcc))}else{TEXT_COLOR}),15,1,true);
        }
    }
    let hint=match page{
        0=>"Найімовірніший варіант з’являється посередині.",
        1=>"Власний колір можна ввести шістьма цифрами HEX.",
        2=>"Експорт може містити приватні слова й фрази.",
        3=>"Перевірка API не надсилає текст або аудіо. Офлайн: whisper-cli.exe + ggml-base.bin.",
        4=>"Назви програм розділяй крапкою з комою, наприклад mail.exe;chat.exe.",
        _=>"Конфігурацію та словники можна перечитати без перезапуску.",
    };
    label(d,rect(LEFT,if page==3{426}else{397},WIDTH,24),hint,SUB,12,0,false);
    fill(d,rect(LEFT,454,WIDTH,1),0x414141);
    label(d,rect(LEFT,473,256,38),if DIRTY.get(){"Є незбережені зміни"}else{"Зміни діють після збереження"},if DIRTY.get(){a}else{SUB},13,0,false);
    fill(d,rect(18,454,168,1),0x383838);
}
pub unsafe fn paint(h:HWND){
    let mut ps:PAINTSTRUCT=std::mem::zeroed();
    let dc=BeginPaint(h,&mut ps);
    let mem=CreateCompatibleDC(dc);
    let bmp=CreateCompatibleBitmap(dc,px(W),px(H));
    let old=SelectObject(mem,bmp);
    body(h,mem);
    BitBlt(dc,0,0,px(W),px(H),mem,0,0,SRCCOPY);
    SelectObject(mem,old);DeleteObject(bmp);DeleteDC(mem);
    EndPaint(h,&ps);
}

// DRAWITEMSTRUCT with native Win32 pointer alignment.
#[repr(C)]
struct Item{
    kind:u32,id:u32,index:u32,action:u32,state:u32,
    hwnd:HWND,dc:HDC,rect:RECT,data:usize,
}
pub unsafe fn draw(h:HWND,l:LPARAM){
    let it=&*(l as *const Item);
    let id=it.id as i32;let d=it.dc;let r=it.rect;
    let a=accent(h);
    let text=field(h,id);
    let hover=HOVER.get()==it.hwnd;
    let bg=if it.state&1!=0{0x505050}else if hover{BTN_HOVER}else{BTN_BG};
    let focus=it.state&16!=0;
    let edge=if focus{a}else{0x414141};
    let nav=(200..206).contains(&id);
    let side=nav||id==super::super::MENU_PROFILE as i32;
    fill(d,r,if side{BG_COLOR}else{BASE});
    let w=((r.right-r.left) as f32/SCALE.get()).round() as i32;
    let height=((r.bottom-r.top) as f32/SCALE.get()).round() as i32;
    if side{
        let active=nav && PAGE.get()==(id-200) as usize;
        let c=if active{a}else{TEXT_COLOR};
        let back=if active{0x373531}else if hover{BTN_BG}else{BG_COLOR};
        rounded(d,r,back,if focus{a}else{back},9);
        if active{rounded(d,rect(1,11,3,20),a,a,2);}
        label(d,rect(9,0,26,height),if nav{NAV[(id-200) as usize].0}else{"\u{e77b}"},if active{a}else{SUB},17,2,true);
        label(d,rect(43,0,w-50,height),&text,c,14,if active{1}else{0},false);
    }else if (31..=34).contains(&id){
        rounded(d,r,bg,edge,10);
        label(d,rect(16,0,w-98,height),&text,TEXT_COLOR,15,0,false);
        let on=checked(h,id);
        let track=if on{a}else{0x656565};
        rounded(d,rect(w-60,14,44,23),track,track,12);
        let dot=if on{DARK}else{TEXT_COLOR};
        rounded(d,rect(w-if on{36}else{57},17,17,17),dot,dot,9);
    }else if (60..65).contains(&id){
        let color=COLORS[(id-60) as usize];
        let active=field(h,20).eq_ignore_ascii_case(&format!("{color:06X}"));
        fill(d,r,BTN_BG);
        rounded(d,rect(3,3,26,26),bgr(color),if hover||focus{TEXT_COLOR}else{bgr(color)},14);
        if active{label(d,r,"\u{e73e}",DARK,14,2,true);}
    }else if id==53 || id==55{
        fill(d,r,BTN_BG);
        let selected=field(h,15)==text;
        rounded(d,r,if selected{a}else{DARK},if selected{a}else{edge},7);
        label(d,r,&text,if selected{DARK}else{TEXT_COLOR},15,1,true);
    }else if id==43{
        if hover||focus{rounded(d,r,BTN_HOVER,edge,8);}
        label(d,r,"\u{e711}",TEXT_COLOR,14,2,true);
    }else if id==40||id==42{
        let primary=id==40;
        let c=if primary{if hover{0xf1fff0}else{a}}else{bg};
        rounded(d,r,c,if primary&&!focus{a}else{edge},9);
        label(d,r,&text,if primary{DARK}else{TEXT_COLOR},15,1,true);
    }else{
        rounded(d,r,bg,edge,10);
        let tint=match id{1004=>PAUSE_COLOR,1015|41=>AI_COLOR,_=>TEXT_COLOR};
        label(d,rect(16,0,w-64,height),&text,tint,15,0,false);
        label(d,rect(w-44,0,30,height),"\u{e76c}",SUB,13,2,true);
    }
}
pub unsafe fn refresh(h:HWND){
    InvalidateRect(h,ptr::null(),0);
    let mut c=GetWindow(h,GW_CHILD);
    while c!=0{
        if GetDlgCtrlID(c)>22{InvalidateRect(c,ptr::null(),0);}
        c=GetWindow(c,GW_HWNDNEXT);
    }
}
use std::ptr;
pub unsafe fn hover(h:HWND){
    let mut p=POINT{x:0,y:0};
    GetCursorPos(&mut p);
    let mut target=WindowFromPoint(p);
    if GetParent(target)!=h||GetDlgCtrlID(target)<=22{target=0}
    let last=HOVER.replace(target);
    if last!=target{
        for c in [last,target]{if c!=0{InvalidateRect(c,ptr::null(),0);}}
    }
}
