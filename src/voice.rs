use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::config::base_dir;
use crate::text::Lang;
use crate::win_hvk::wide;

#[link(name = "winmm")]
extern "system" {
    fn mciSendStringW(
        lpsz_command: *const u16,
        lpsz_return_string: *mut u16,
        cch_return: u32,
        hwnd_callback: isize,
    ) -> u32;
}

fn mci(cmd: &str) -> u32 {
    let w = wide(cmd);
    unsafe { mciSendStringW(w.as_ptr(), std::ptr::null_mut(), 0, 0) }
}

enum VoiceCmd {
    Start(PathBuf,u32, Sender<Result<(), String>>),
    StopAndSave(PathBuf, Sender<Result<(), String>>),
    Shutdown,
}

pub struct VoiceRecorder {
    recording: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    wav_path: PathBuf,
    tx: Sender<VoiceCmd>,
}

impl VoiceRecorder {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<VoiceCmd>();
        thread::spawn(move || {
            let mut active = false;
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    VoiceCmd::Start(path,mic, reply) => {
                        let _ = fs::remove_file(&path);
                        mci("close hvkrec");
                        if mci("open new Type waveaudio Alias hvkrec") != 0 {
                            let _ = reply.send(Err("Не вдалося відкрити мікрофон".into()));
                            continue;
                        }
                        if mic>0 && mci(&format!("set hvkrec input {}",mic-1))!=0{
                            mci("close hvkrec");let _=reply.send(Err("Пристрій недоступний. Обери 0".into()));continue;
                        }
                        let _ = mci("set hvkrec bitspersample 16 samplespersec 16000 channels 1 alignment 2 bytespersec 32000");
                        if mci("record hvkrec") != 0 {
                            mci("close hvkrec");
                            let _ = reply.send(Err("Не вдалося почати запис".into()));
                            continue;
                        }
                        active = true;
                        let _ = reply.send(Ok(()));
                    }
                    VoiceCmd::StopAndSave(path, reply) => {
                        if !active {
                            let _ = reply.send(Err("Запис не активний".into()));
                            continue;
                        }
                        let path_str = path.to_string_lossy().replace('"', "");
                        let _ = mci("stop hvkrec");
                        let save_rc = mci(&format!("save hvkrec \"{path_str}\""));
                        let _ = mci("close hvkrec");
                        active = false;
                        if save_rc != 0 {
                            let _ = reply.send(Err("Не вдалося зберегти запис".into()));
                        } else {
                            let _ = reply.send(Ok(()));
                        }
                    }
                    VoiceCmd::Shutdown => {
                        if active {
                            let _ = mci("stop hvkrec");
                            let _ = mci("close hvkrec");
                        }
                        break;
                    }
                }
            }
        });

        Self {
            recording: Arc::new(AtomicBool::new(false)),
            busy: Arc::new(AtomicBool::new(false)),
            wav_path: base_dir().join("hvk_voice_tmp.wav"),
            tx,
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Acquire)
    }

    pub fn start(&self,mic:u32) -> Result<(), String> {
        if self.is_recording() {
            return Ok(());
        }
        if self.busy.load(Ordering::Acquire) {
            return Err("Розпізнавання ще триває...".into());
        }
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(VoiceCmd::Start(self.wav_path.clone(),mic, rtx))
            .map_err(|_| "Аудіопотік недоступний".to_string())?;
        let res = rrx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| Err("Таймаут запуску мікрофона".into()));
        if res.is_ok() {
            self.recording.store(true, Ordering::Release);
        }
        res
    }

    pub fn stop_and_transcribe(
        &self,
        offline:bool,
        api_key: String,
        model: String,
        lang: Lang,
        valid:impl Fn()->bool+Send+'static,
        on_done: impl FnOnce(Result<String, String>) + Send + 'static,
    ) {
        if !self.recording.swap(false, Ordering::AcqRel) {
            return;
        }
        self.busy.store(true, Ordering::Release);
        let path = self.wav_path.clone();
        let tx = self.tx.clone();
        let busy = Arc::clone(&self.busy);

        thread::spawn(move || {
            let (rtx, rrx) = mpsc::channel();
            if tx.send(VoiceCmd::StopAndSave(path.clone(), rtx)).is_err() {
                busy.store(false, Ordering::Release);
                on_done(Err("Аудіопотік недоступний".into()));
                return;
            }
            let save_res = rrx
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| Err("Таймаут збереження запису".into()));
            if let Err(err) = save_res {
                let _ = fs::remove_file(&path);
                busy.store(false, Ordering::Release);
                on_done(Err(err));
                return;
            }
            let res=if !valid(){Err("Змінився фокус. Запис скасовано".into())}
                else if offline{local(&path,lang)}else{transcribe_wav(&path,&api_key,&model,lang,valid)};
            let _ = fs::remove_file(&path);
            busy.store(false, Ordering::Release);
            on_done(res);
        });
    }
}

impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        let _ = self.tx.send(VoiceCmd::Shutdown);
        if !self.busy.load(Ordering::Acquire) {
            let _ = fs::remove_file(&self.wav_path);
        }
    }
}

fn transcribe_wav(
    path: &PathBuf,
    api_key: &str,
    model: &str,
    lang: Lang,
    valid:impl Fn()->bool,
) -> Result<String, String> {
    if fs::metadata(path).map_err(|e|e.to_string())?.len()>24*1024*1024{return Err("Завеликий запис".into())}
    let audio = fs::read(path).map_err(|_| "Файл запису не знайдено".to_string())?;
    if audio.len() < 1024 {
        return Err("Запис занадто короткий".into());
    }
    let boundary = "----HvkVoiceBoundary7MA4YWxkTrZu0gW";
    let lang_code = match lang {
        Lang::Uk => "uk",
        Lang::En => "en",
    };

    let mut body = Vec::with_capacity(audio.len() + 1024);
    let push_field = |buf: &mut Vec<u8>, name: &str, value: &str| {
        buf.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        buf.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    };
    push_field(&mut body, "model", model.trim());
    push_field(&mut body, "language", lang_code);
    push_field(&mut body, "response_format", "json");

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n",
    );
    body.extend_from_slice(b"Content-Type: audio/wav\r\n\r\n");
    body.extend_from_slice(&audio);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    if !valid(){return Err("Змінився фокус. Запис не надіслано".into())}
    let resp = agent
        .post("https://api.groq.com/openai/v1/audio/transcriptions")
        .set("Authorization", &format!("Bearer {}", api_key.trim()))
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send_bytes(&body)
        .map_err(|e| match e {ureq::Error::Status(429,_)=>"Вичерпано ліміт Groq".to_string(),ureq::Error::Status(n,_)=>format!("Groq HTTP {n}"),_=>"Groq недоступний".to_string()})?;

    let val: Value = resp
        .into_json()
        .map_err(|_| "Некоректна відповідь Groq API".to_string())?;
    let text = val
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err("Мовлення не розпізнано".into());
    }
    Ok(text)
}

fn local(path:&std::path::Path,lang:Lang)->Result<String,String>{
    use std::os::windows::process::CommandExt;
    let root=std::env::current_exe().map_err(|e|e.to_string())?.with_file_name("whisper");
    let exe=root.join("whisper-cli.exe");
    let model=root.join("ggml-base.bin");
    if !exe.is_file()||!model.is_file(){return Err("Потрібні whisper/whisper-cli.exe та ggml-base.bin поруч з EXE".into())}
    let out=path.with_extension("wav.txt");
    if out.exists(){fs::remove_file(&out).map_err(|e|e.to_string())?;}
    let mut child=std::process::Command::new(exe).current_dir(&root).creation_flags(0x08000000)
        .arg("-m").arg(model).arg("-f").arg(path).args(["-l",if lang==Lang::Uk{"uk"}else{"en"},"-nt","-otxt","-of"]).arg(path)
        .spawn().map_err(|e|e.to_string())?;
    let start=std::time::Instant::now();
    let ok=loop{
        if let Ok(Some(s))=child.try_wait(){break s.success()}
        if start.elapsed().as_secs()>90{let _=child.kill();let _=child.wait();break false}
        thread::sleep(Duration::from_millis(100));
    };
    let text=fs::read_to_string(&out).unwrap_or_default().trim().to_string();
    let _=fs::remove_file(out);
    if !ok||text.is_empty(){Err("Помилка локального розпізнавання".into())}else{Ok(text)}
}

#[test]
fn cancelled_audio_never_posts(){
    let p=std::env::temp_dir().join(format!("hvk-cancel-{}.wav",std::process::id()));
    fs::write(&p,[0u8;2048]).unwrap();
    let result=transcribe_wav(&p,"","",Lang::Uk,||false);
    fs::remove_file(p).unwrap();
    assert!(result.unwrap_err().contains("не надіслано"));
}
