use sha2::{Digest, Sha256};
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
const ZIP:&str="https://github.com/ggml-org/llama.cpp/releases/download/b13648/llama-b13648-bin-win-cpu-x64.zip";
const ZIP_HASH: &str = "7edfeb5d798100fd4ef02e4f739df2473acb46821c09a72fcd8cc6e798ba2884";
const MODEL: &str = "qwen2.5-0.5b-instruct-q4_k_m.gguf";
const MODEL_HASH: &str = "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db";
static CANCEL: AtomicBool = AtomicBool::new(false);
fn dir() -> PathBuf {
    crate::config::base_dir().join("llama-b13648")
}
fn cli() -> PathBuf {
    dir().join("llama-cli.exe")
}
pub fn ready() -> bool {
    cli().is_file() && dir().join(MODEL).is_file() && dir().join("verified-v1").is_file()
}
pub fn cancel() {
    CANCEL.store(true, Ordering::Release);
}
fn sha(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut b = [0u8; 65536];
    loop {
        let n = f.read(&mut b).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}
fn download(
    url: &str,
    path: &Path,
    hash: &str,
    cap: u64,
    progress: &impl Fn(&str),
) -> Result<(), String> {
    if sha(path).ok().as_deref() == Some(hash) {
        return Ok(());
    }
    let tmp = path.with_extension("part");
    let agent = ureq::AgentBuilder::new()
        .redirects(8)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(45))
        .build();
    if sha(&tmp).ok().as_deref() == Some(hash) {
        return fs::rename(&tmp, path).map_err(|e| e.to_string());
    }
    let mut offset = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if offset >= cap {
        offset = 0;
    }
    let request = |at: u64| {
        let mut req = agent.get(url).set("User-Agent", "HVK-AI-Bar");
        if at > 0 {
            req = req.set("Range", &format!("bytes={at}-"));
        }
        req.call()
    };
    let mut response = match request(offset) {
        Ok(v) => v,
        Err(ureq::Error::Status(416, _)) if offset > 0 => {
            offset = 0;
            request(0).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    if offset > 0
        && (response.status() != 206
            || !response
                .header("Content-Range")
                .is_some_and(|v| v.starts_with(&format!("bytes {offset}-"))))
    {
        offset = 0;
        if response.status() != 200 {
            response = request(0).map_err(|e| e.to_string())?;
        }
    }
    if offset == 0 && response.status() != 200 {
        return Err("Unexpected download response".into());
    }
    let size = response
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .map(|n| n.saturating_add(offset));
    if size.is_some_and(|n| n > cap) {
        return Err("Download too large".into());
    }
    let mut input = response.into_reader();
    let mut out = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(offset > 0)
        .truncate(offset == 0)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let mut n = offset;
    let mut b = [0u8; 65536];
    let mut last = n / 1048576;
    loop {
        if CANCEL.load(Ordering::Acquire) {
            return Err("Скасовано".into());
        }
        let count = input.read(&mut b).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        n += count as u64;
        if n > cap {
            return Err("Download too large".into());
        }
        out.write_all(&b[..count]).map_err(|e| e.to_string())?;
        if n / 1048576 > last {
            last = n / 1048576;
            progress(&format!(
                "{} МБ / {} МБ",
                last,
                size.unwrap_or(cap) / 1048576
            ));
        }
    }
    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    if sha(&tmp)? != hash {
        let _ = fs::remove_file(&tmp);
        return Err("SHA-256 mismatch".into());
    }
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    fs::rename(tmp, path).map_err(|e| e.to_string())
}
pub fn install(progress: impl Fn(&str)) -> Result<(), String> {
    CANCEL.store(false, Ordering::Release);
    let d = dir();
    fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    if ready() {
        return Ok(());
    }
    let archive = d.join("runtime.zip");
    progress("llama.cpp…");
    download(ZIP, &archive, ZIP_HASH, 128 * 1024 * 1024, &progress)?;
    crate::archive::extract_runtime(&archive, &d, "llama-cli.exe", || {
        if CANCEL.load(Ordering::Acquire) {
            Err("Скасовано".into())
        } else {
            Ok(())
        }
    })?;
    let _ = fs::remove_file(archive);
    progress("Qwen 0.5B · ~491 МБ");
    download(
        &format!("https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/{MODEL}"),
        &d.join(MODEL),
        MODEL_HASH,
        550 * 1024 * 1024,
        &progress,
    )?;
    fs::write(d.join("verified-v1"), MODEL_HASH).map_err(|e| e.to_string())
}
pub fn complete(
    system: &str,
    prompt: &str,
    tokens: usize,
    valid: &impl Fn() -> bool,
) -> Result<String, String> {
    if !ready() || !valid() {
        return Err("Local AI unavailable".into());
    }
    let text = prompt;
    let mut child = Command::new(cli())
        .current_dir(dir())
        .creation_flags(0x08000000)
        .arg("-m")
        .arg(dir().join(MODEL))
        .args([
            "-sys",
            system,
            "-p",
            text,
            "--single-turn",
            "--no-display-prompt",
            "--simple-io",
            "--color",
            "off",
            "--no-show-timings",
            "-n",
            &tokens.min(256).to_string(),
            "-c",
            "2048",
            "-t",
            "2",
            "--temp",
            "0.0",
            "-ngl",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Missing stdout".to_string())?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.by_ref().take(65536).read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    loop {
        if !valid() || start.elapsed() > Duration::from_secs(8) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err("Local AI timeout".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().unwrap_or_default();
                if !status.success() {
                    return Err("Local AI failed".into());
                }
                return String::from_utf8(out)
                    .map(|s| s.trim().to_owned())
                    .map_err(|e| e.to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
}
