//! Extract only validated, pinned runtime binaries after SHA-256 verification.
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub fn extract_runtime(
    zip_path: &Path,
    dest: &Path,
    required: &str,
    valid: impl Fn() -> Result<(), String>,
) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = dest.join(format!(".runtime-stage-{}-{stamp}", std::process::id()));
    fs::create_dir(&path).map_err(|e| e.to_string())?;
    let stage = Stage(path);
    let mut names = HashSet::new();
    let mut total = 0u64;
    if zip.len() > 2048 {
        return Err("Too many ZIP entries".into());
    }
    for i in 0..zip.len() {
        valid()?;
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.enclosed_name().ok_or("Unsafe ZIP path")?;
        if !entry.is_file() {
            continue;
        }
        let Some(part) = name.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = part.to_ascii_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".dll")) {
            continue;
        }
        if !part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !names.insert(lower.clone())
        {
            return Err("Invalid or duplicate runtime filename".into());
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err("Runtime symlink rejected".into());
        }
        let expected = entry.size();
        total = total
            .checked_add(expected)
            .filter(|n| *n <= 1024 * 1024 * 1024)
            .ok_or("Runtime archive too large")?;
        let target = stage.0.join(&lower);
        let mut out = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(target)
            .map_err(|e| e.to_string())?;
        let mut buf = [0u8; 65536];
        let mut written = 0u64;
        loop {
            valid()?;
            let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > expected {
                return Err("ZIP entry exceeded declared size".into());
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        if written != expected {
            return Err("ZIP entry truncated".into());
        }
        out.sync_all().map_err(|e| e.to_string())?;
    }
    if !names.contains(required) {
        return Err(format!("Missing {required}"));
    }
    valid()?;
    // Move the entry point last, so a new incomplete install does not appear ready.
    for name in names.iter().filter(|n| n.as_str() != required) {
        fs::rename(stage.0.join(name), dest.join(name)).map_err(|e| e.to_string())?;
    }
    fs::rename(stage.0.join(required), dest.join(required)).map_err(|e| e.to_string())
}

#[test]
fn runtime_extracts_nested_binary_and_rejects_missing_entry() {
    let root = std::env::temp_dir().join(format!(
        "hvk-zip-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let guard = Stage(root.clone());
    let source = root.join("test.zip");
    let mut writer = zip::ZipWriter::new(fs::File::create(&source).unwrap());
    writer
        .start_file("bin/example.exe", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"example").unwrap();
    writer.finish().unwrap();
    let dest = root.join("out");
    fs::create_dir(&dest).unwrap();
    assert!(extract_runtime(&source, &dest, "missing.exe", || Ok(())).is_err());
    assert!(!dest.join("example.exe").exists());
    extract_runtime(&source, &dest, "example.exe", || Ok(())).unwrap();
    assert_eq!(fs::read(dest.join("example.exe")).unwrap(), b"example");
    drop(guard);
}
