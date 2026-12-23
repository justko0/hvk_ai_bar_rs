use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::config::base_dir;
use crate::text::Lang;
use crate::win_hvk::wide;

pub const GEMINI_DAILY_LIMIT: u32 = 300;
pub const GROQ_DAILY_LIMIT: u32 = 100;
pub const CF_DAILY_NEURONS: u32 = 10_000;

#[derive(Clone, Debug, Default)]
pub struct VoiceStats {
    pub day_utc: u64,
    pub gemini_used: u32,
    pub groq_used: u32,
    pub cf_neurons_used: u32,
    pub offline_used: u32,
}

fn current_utc_day() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86_400
}

fn stats_path() -> PathBuf {
    base_dir().join("voice_stats.json")
}

pub fn load_stats() -> VoiceStats {
    let today = current_utc_day();
    let Ok(raw) = fs::read_to_string(stats_path()) else {
        return VoiceStats { day_utc: today, ..Default::default() };
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return VoiceStats { day_utc: today, ..Default::default() };
    };
    let saved_day = v.get("day_utc").and_then(Value::as_u64).unwrap_or(0);
    if saved_day != today {
        return VoiceStats { day_utc: today, ..Default::default() };
    }
    VoiceStats {
        day_utc: today,
        gemini_used: v.get("gemini_used").and_then(Value::as_u64).unwrap_or(0) as u32,
        groq_used: v.get("groq_used").and_then(Value::as_u64).unwrap_or(0) as u32,
        cf_neurons_used: v.get("cf_neurons_used").and_then(Value::as_u64).unwrap_or(0) as u32,
        offline_used: v.get("offline_used").and_then(Value::as_u64).unwrap_or(0) as u32,
    }
}

fn save_stats(s: &VoiceStats) {
    let payload = json!({
        "day_utc": s.day_utc,
        "gemini_used": s.gemini_used,
        "groq_used": s.groq_used,
        "cf_neurons_used": s.cf_neurons_used,
        "offline_used": s.offline_used,
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        let _ = fs::write(stats_path(), text);
    }
}

pub fn is_offline_ready() -> bool {
    let Ok(root) = whisper_dir() else { return false };
    root.join("whisper-cli.exe").is_file() && root.join("ggml-base.bin").is_file()
}

pub fn stats_summary() -> String {
    let s = load_stats();
    let g_left = GEMINI_DAILY_LIMIT.saturating_sub(s.gemini_used);
    let q_left = GROQ_DAILY_LIMIT.saturating_sub(s.groq_used);
    let c_left = CF_DAILY_NEURONS.saturating_sub(s.cf_neurons_used);
    let off_status = if is_offline_ready() {
        "встановлено ✓"
    } else {
        "не встановлено"
    };
    format!(
        "Голосові ліміти за сьогодні (скидання о 00:00 UTC):\n\
1. Gemini: {}/{} використано (залишилось {})\n\
2. Groq (whisper-large-v3-turbo): {}/{} (залишилось {})\n\
3. Cloudflare Workers AI: {}/{} нейронів (залишилось {})\n\
4. Офлайн whisper.cpp: {} (використано сьогодні: {})\n\n\
Пріоритет: Gemini → Groq → Cloudflare → Офлайн",
        s.gemini_used, GEMINI_DAILY_LIMIT, g_left,
        s.groq_used, GROQ_DAILY_LIMIT, q_left,
        s.cf_neurons_used, CF_DAILY_NEURONS, c_left,
        off_status, s.offline_used
    )
}

pub fn whisper_dir() -> Result<PathBuf, String> {
    Ok(std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("whisper"))
}

pub fn install_offline_whisper(on_progress: impl Fn(&str)) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let dir = whisper_dir()?;
    fs::create_dir_all(&dir).map_err(|e| format!("Не вдалося створити папку whisper: {e}"))?;

    let exe = dir.join("whisper-cli.exe");
    let model = dir.join("ggml-base.bin");

    if !exe.is_file() {
        on_progress("Завантаження whisper.cpp для Windows…");
        let zip_path = dir.join("whisper-bin-x64.zip");
        let agent = ureq::AgentBuilder::new()
            .redirects(10)
            .timeout(Duration::from_secs(180))
            .build();
        let urls = [
            "https://github.com/ggml-org/whisper.cpp/releases/latest/download/whisper-bin-x64.zip",
            "https://github.com/ggerganov/whisper.cpp/releases/latest/download/whisper-bin-x64.zip",
        ];
        let mut downloaded = false;
        let mut last_err = String::new();
        for url in urls {
            match agent
                .get(url)
                .set("User-Agent", "HVK_AI_Bar/1.0")
                .call()
            {
                Ok(resp) => {
                    let mut reader = resp.into_reader();
                    let mut out = fs::File::create(&zip_path).map_err(|e| e.to_string())?;
                    if let Err(e) = std::io::copy(&mut reader, &mut out) {
                        last_err = e.to_string();
                        drop(out);
                        let _ = fs::remove_file(&zip_path);
                        continue;
                    }
                    downloaded = true;
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            }
        }
        if !downloaded {
            return Err(format!("Не вдалося завантажити whisper-cli ({last_err})"));
        }

        on_progress("Розпакування whisper.cpp…");
        let zip_s = zip_path.to_string_lossy().replace('\'', "''");
        let dir_s = dir.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "Expand-Archive -LiteralPath '{zip_s}' -DestinationPath '{dir_s}' -Force; \
             Get-ChildItem -LiteralPath '{dir_s}' -Recurse -File | Where-Object {{ $_.DirectoryName -ne '{dir_s}' -and ($_.Extension -eq '.exe' -or $_.Extension -eq '.dll') }} | Move-Item -Destination '{dir_s}' -Force"
        );
        let status = std::process::Command::new("powershell")
            .creation_flags(0x08000000)
            .args(["-NoProfile", "-Command", &ps])
            .status()
            .map_err(|e| format!("Помилка розпакування: {e}"))?;
        let _ = fs::remove_file(&zip_path);
        if !status.success() || !exe.is_file() {
            return Err("Не вдалося знайти whisper-cli.exe після розпакування".into());
        }
    }

    if !model.is_file() {
        on_progress("Завантаження моделі ggml-base.bin (~142 МБ)…");
        let agent = ureq::AgentBuilder::new()
            .redirects(10)
            .timeout(Duration::from_secs(300))
            .build();
        let resp = agent
            .get("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin")
            .set("User-Agent", "HVK_AI_Bar/1.0")
            .call()
            .map_err(|e| format!("Не вдалося завантажити ggml-base.bin: {e}"))?;
        let tmp = model.with_extension("bin.tmp");
        let mut reader = resp.into_reader();
        let mut out = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        std::io::copy(&mut reader, &mut out).map_err(|e| e.to_string())?;
        drop(out);
        fs::rename(tmp, &model).map_err(|e| e.to_string())?;
    }

    Ok(())
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

#[derive(Clone, Debug)]
pub struct VoiceConfig {
    pub offline: bool,
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub groq_api_key: String,
    pub groq_model: String,
    pub cf_account_id: String,
    pub cf_api_token: String,
}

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
    Start(PathBuf, u32, Sender<Result<(), String>>),
    StopAndSave(PathBuf, Sender<Result<(), String>>),
    Cancel(PathBuf),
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
                    VoiceCmd::Start(path, mic, reply) => {
                        let _ = fs::remove_file(&path);
                        mci("close hvkrec");
                        if mci("open new Type waveaudio Alias hvkrec") != 0 {
                            let _ = reply.send(Err("Не вдалося відкрити мікрофон".into()));
                            continue;
                        }
                        if mic > 0 && mci(&format!("set hvkrec input {}", mic - 1)) != 0 {
                            mci("close hvkrec");
                            let _ = reply.send(Err("Пристрій недоступний. Обери 0".into()));
                            continue;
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
                    VoiceCmd::Cancel(path) => {
                        if active {
                            let _ = mci("stop hvkrec");
                            let _ = mci("close hvkrec");
                            active = false;
                        }
                        let _ = fs::remove_file(&path);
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

    pub fn cancel(&self) {
        if self.recording.swap(false, Ordering::AcqRel) {
            let _ = self.tx.send(VoiceCmd::Cancel(self.wav_path.clone()));
        }
    }

    pub fn start(&self, mic: u32) -> Result<(), String> {
        if self.is_recording() {
            return Ok(());
        }
        if self.busy.load(Ordering::Acquire) {
            return Err("Розпізнавання ще триває...".into());
        }
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(VoiceCmd::Start(self.wav_path.clone(), mic, rtx))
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
        cfg: VoiceConfig,
        lang: Lang,
        valid: impl Fn() -> bool + Send + 'static,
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
            let res = if !valid() {
                Err("Змінився фокус. Запис скасовано".into())
            } else {
                transcribe_with_fallback(&path, &cfg, lang, &valid)
            };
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

fn transcribe_with_fallback(
    path: &Path,
    cfg: &VoiceConfig,
    lang: Lang,
    valid: &impl Fn() -> bool,
) -> Result<String, String> {
    if cfg.offline {
        let res = local(path, lang);
        if res.is_ok() {
            let mut s = load_stats();
            s.offline_used += 1;
            save_stats(&s);
        }
        return res;
    }

    let mut errors = Vec::new();
    let mut stats = load_stats();

    // 1. Gemini (300/день)
    if !cfg.gemini_api_key.trim().is_empty() && stats.gemini_used < GEMINI_DAILY_LIMIT {
        if !valid() {
            return Err("Змінився фокус. Запис не надіслано".into());
        }
        match transcribe_gemini(path, &cfg.gemini_api_key, &cfg.gemini_model, lang) {
            Ok(text) => {
                stats.gemini_used += 1;
                save_stats(&stats);
                return Ok(text);
            }
            Err(e) => errors.push(format!("Gemini: {e}")),
        }
    }

    // 2. Groq (whisper-large-v3-turbo, 100/день)
    if !cfg.groq_api_key.trim().is_empty() && stats.groq_used < GROQ_DAILY_LIMIT {
        if !valid() {
            return Err("Змінився фокус. Запис не надіслано".into());
        }
        match transcribe_groq(path, &cfg.groq_api_key, &cfg.groq_model, lang) {
            Ok(text) => {
                stats.groq_used += 1;
                save_stats(&stats);
                return Ok(text);
            }
            Err(e) => errors.push(format!("Groq: {e}")),
        }
    }

    // 3. Cloudflare Workers AI (10 000 нейронів/день)
    if !cfg.cf_account_id.trim().is_empty()
        && !cfg.cf_api_token.trim().is_empty()
        && stats.cf_neurons_used < CF_DAILY_NEURONS
    {
        if !valid() {
            return Err("Змінився фокус. Запис не надіслано".into());
        }
        match transcribe_cloudflare(path, &cfg.cf_account_id, &cfg.cf_api_token, lang) {
            Ok((text, neurons)) => {
                stats.cf_neurons_used = stats.cf_neurons_used.saturating_add(neurons);
                save_stats(&stats);
                return Ok(text);
            }
            Err(e) => errors.push(format!("Cloudflare: {e}")),
        }
    }

    // 4. Автоматичний fallback на офлайн whisper.cpp
    if !valid() {
        return Err("Змінився фокус. Запис скасовано".into());
    }
    match local(path, lang) {
        Ok(text) => {
            stats.offline_used += 1;
            save_stats(&stats);
            Ok(text)
        }
        Err(local_err) => {
            if errors.is_empty() {
                Err(local_err)
            } else {
                Err(format!("{} | Офлайн: {local_err}", errors.join(" | ")))
            }
        }
    }
}

fn transcribe_gemini(
    path: &Path,
    api_key: &str,
    model: &str,
    lang: Lang,
) -> Result<String, String> {
    let audio = fs::read(path).map_err(|_| "Файл запису не знайдено".to_string())?;
    if audio.len() < 1024 {
        return Err("Запис занадто короткий".into());
    }
    if audio.len() > 18 * 1024 * 1024 {
        return Err("Завеликий запис для Gemini".into());
    }
    let b64 = base64_encode(&audio);
    let lang_prompt = match lang {
        Lang::Uk => "Transcribe this audio accurately in Ukrainian. Return only the spoken text, nothing else.",
        Lang::En => "Transcribe this audio accurately in English. Return only the spoken text, nothing else.",
    };
    let payload = json!({
        "contents": [{
            "parts": [
                { "text": lang_prompt },
                { "inline_data": { "mime_type": "audio/wav", "data": b64 } }
            ]
        }],
        "generationConfig": { "temperature": 0.0 }
    });
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
        model.trim()
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    let resp = agent
        .post(&url)
        .set("x-goog-api-key", api_key.trim())
        .send_json(payload)
        .map_err(|e| match e {
            ureq::Error::Status(429, _) => "ліміт 429".to_string(),
            ureq::Error::Status(n, _) => format!("HTTP {n}"),
            _ => "недоступний".to_string(),
        })?;
    let val: Value = resp
        .into_json()
        .map_err(|_| "некоректна відповідь".to_string())?;
    let text = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        Err("мовлення не розпізнано".into())
    } else {
        Ok(text)
    }
}

fn transcribe_groq(
    path: &Path,
    api_key: &str,
    model: &str,
    lang: Lang,
) -> Result<String, String> {
    if fs::metadata(path).map_err(|e| e.to_string())?.len() > 24 * 1024 * 1024 {
        return Err("Завеликий запис".into());
    }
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
    let resp = agent
        .post("https://api.groq.com/openai/v1/audio/transcriptions")
        .set("Authorization", &format!("Bearer {}", api_key.trim()))
        .set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send_bytes(&body)
        .map_err(|e| match e {
            ureq::Error::Status(429, _) => "ліміт 429".to_string(),
            ureq::Error::Status(n, _) => format!("HTTP {n}"),
            _ => "недоступний".to_string(),
        })?;

    let val: Value = resp
        .into_json()
        .map_err(|_| "некоректна відповідь".to_string())?;
    let text = val
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err("мовлення не розпізнано".into());
    }
    Ok(text)
}

fn transcribe_cloudflare(
    path: &Path,
    account_id: &str,
    api_token: &str,
    lang: Lang,
) -> Result<(String, u32), String> {
    let audio = fs::read(path).map_err(|_| "Файл запису не знайдено".to_string())?;
    if audio.len() < 1024 {
        return Err("Запис занадто короткий".into());
    }
    // 16kHz 16-bit mono = 32000 bytes/sec; груба оцінка ~1.5 нейрона на секунду
    let secs = (audio.len() as f32 / 32_000.0).max(1.0);
    let est_neurons = (secs * 1.5).ceil() as u32;

    let b64 = base64_encode(&audio);
    let lang_code = match lang {
        Lang::Uk => "uk",
        Lang::En => "en",
    };
    let payload = json!({
        "audio": b64,
        "language": lang_code,
    });
    let url = format!(
        "https://api.cloudflare.com/client/v4/accounts/{}/ai/run/@cf/openai/whisper-large-v3-turbo",
        account_id.trim()
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(25))
        .build();
    let resp = agent
        .post(&url)
        .set("Authorization", &format!("Bearer {}", api_token.trim()))
        .send_json(payload)
        .map_err(|e| match e {
            ureq::Error::Status(429, _) => "ліміт 429".to_string(),
            ureq::Error::Status(n, _) => format!("HTTP {n}"),
            _ => "недоступний".to_string(),
        })?;
    let val: Value = resp
        .into_json()
        .map_err(|_| "некоректна відповідь".to_string())?;
    let text = val
        .get("result")
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        Err("мовлення не розпізнано".into())
    } else {
        Ok((text, est_neurons))
    }
}

fn local(path: &Path, lang: Lang) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let root = whisper_dir()?;
    let exe = root.join("whisper-cli.exe");
    let model = root.join("ggml-base.bin");
    if !exe.is_file() || !model.is_file() {
        return Err("Встанови офлайн-голос у Налаштування → Голос".into());
    }
    let out = path.with_extension("wav.txt");
    if out.exists() {
        fs::remove_file(&out).map_err(|e| e.to_string())?;
    }
    let mut child = std::process::Command::new(exe)
        .current_dir(&root)
        .creation_flags(0x08000000)
        .arg("-m")
        .arg(model)
        .arg("-f")
        .arg(path)
        .args(["-l", if lang == Lang::Uk { "uk" } else { "en" }, "-nt", "-otxt", "-of"])
        .arg(path)
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = std::time::Instant::now();
    let ok = loop {
        if let Ok(Some(s)) = child.try_wait() {
            break s.success();
        }
        if start.elapsed().as_secs() > 90 {
            let _ = child.kill();
            let _ = child.wait();
            break false;
        }
        thread::sleep(Duration::from_millis(100));
    };
    let text = fs::read_to_string(&out).unwrap_or_default().trim().to_string();
    let _ = fs::remove_file(out);
    if !ok || text.is_empty() {
        Err("Помилка локального розпізнавання".into())
    } else {
        Ok(text)
    }
}

#[test]
fn base64_smoke() {
    assert_eq!(base64_encode(b"hvk"), "aHZr");
    assert_eq!(base64_encode(b"a"), "YQ==");
}

#[test]
fn cancelled_audio_never_posts() {
    let p = std::env::temp_dir().join(format!("hvk-cancel-{}.wav", std::process::id()));
    fs::write(&p, [0u8; 2048]).unwrap();
    let cfg = VoiceConfig {
        offline: false,
        gemini_api_key: "dummy".into(),
        gemini_model: "gemini-3.5-flash-lite".into(),
        groq_api_key: String::new(),
        groq_model: "whisper-large-v3-turbo".into(),
        cf_account_id: String::new(),
        cf_api_token: String::new(),
    };
    let result = transcribe_with_fallback(&p, &cfg, Lang::Uk, &|| false);
    fs::remove_file(p).unwrap();
    assert!(result.unwrap_err().contains("не надіслано"));
}
