//! The few things of the registry that are needed, all below HKEY_CURRENT_USER.
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Registry::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn text(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}
pub fn get(path: &str, name: &str) -> Option<Vec<u8>> {
    let (path, name) = (wide(path), wide(name));
    let mut b = vec![0u8; 2048];
    let mut n = b.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr(), RRF_RT_ANY, null_mut(), b.as_mut_ptr() as _, &mut n) };
    (r == 0).then(|| {
        b.truncate(n as usize);
        b
    })
}
pub fn get_u32(path: &str, name: &str) -> Option<u32> {
    Some(u32::from_le_bytes(get(path, name)?.try_into().ok()?))
}
pub fn get_text(path: &str, name: &str) -> Option<String> {
    let b = get(path, name)?;
    Some(text(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
}
fn put(path: &str, name: &str, kind: u32, d: &[u8]) -> bool {
    let (path, name) = (wide(path), wide(name));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr(), kind, if d.is_empty() { null() } else { d.as_ptr() as _ }, d.len() as u32) == 0 }
}
pub fn set_bytes(path: &str, name: &str, d: &[u8]) -> bool {
    put(path, name, REG_BINARY, d)
}
pub fn set_u32(path: &str, name: &str, v: u32) -> bool {
    put(path, name, REG_DWORD, &v.to_le_bytes())
}
pub fn set_text(path: &str, name: &str, v: &str) -> bool {
    put(path, name, REG_SZ, &wide(v).iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>())
}
pub fn remove(path: &str, name: &str) {
    let (path, name) = (wide(path), wide(name));
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr()) };
}
