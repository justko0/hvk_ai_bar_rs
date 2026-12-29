use crate::win_hvk::wide;
use std::{io, ptr};
#[repr(C)]
struct Credential {
    flags: u32,
    kind: u32,
    target: *mut u16,
    comment: *mut u16,
    written: [u32; 2],
    size: u32,
    blob: *mut u8,
    persist: u32,
    count: u32,
    attributes: *mut std::ffi::c_void,
    alias: *mut u16,
    user: *mut u16,
}
#[link(name = "advapi32")]
extern "system" {
    fn CredReadW(name: *const u16, kind: u32, flags: u32, out: *mut *mut Credential) -> i32;
    fn CredFree(p: *mut Credential);
    fn CredWriteW(c: *const Credential, flags: u32) -> i32;
    fn CredDeleteW(name: *const u16, kind: u32, flags: u32) -> i32;
}
fn target(provider: &str) -> Vec<u16> {
    wide(&format!("HVK_AI_Bar/{provider}"))
}
pub fn read(provider: &str) -> String {
    unsafe {
        let mut p = ptr::null_mut();
        if CredReadW(target(provider).as_ptr(), 1, 0, &mut p) == 0 {
            return String::new();
        }
        let c = &*p;
        let key = if c.blob.is_null() || c.size > 2560 {
            String::new()
        } else {
            String::from_utf8_lossy(std::slice::from_raw_parts(c.blob, c.size as usize))
                .into_owned()
        };
        CredFree(p);
        key
    }
}
pub fn store(provider: &str, key: &str) -> io::Result<()> {
    let mut name = target(provider);
    unsafe {
        if key.is_empty() {
            if CredDeleteW(name.as_ptr(), 1, 0) == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(1168) {
                    return Err(err);
                }
            }
            return Ok(());
        }
        if key.len() > 2560 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Невірний ключ"));
        }
        let mut c: Credential = std::mem::zeroed();
        c.kind = 1;
        c.persist = 2;
        c.target = name.as_mut_ptr();
        c.size = key.len() as u32;
        c.blob = key.as_ptr() as *mut u8;
        if CredWriteW(&c, 0) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
