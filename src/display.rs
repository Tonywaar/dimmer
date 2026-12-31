//! The screens: how bright they are, and HDR. The ways to set them were worked out by Smooth (github.com/fursonek/smooth).
use crate::reg::{text, wide};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone)]
pub struct Screen {
    /// `\\.\DISPLAY1` and the number of the connection, as two screens that show the same share the first.
    pub key: String,
    pub name: String,
    pub level: f32,
    way: Way,
}
#[derive(Clone)]
enum Way {
    /// The laptop's own panel.
    Panel,
    /// The brightness Windows has for ordinary content on an HDR screen.
    White(DISPLAYCONFIG_PATH_TARGET_INFO),
    /// DDC/CI over the cable, with the darkest and the brightest value.
    Cable(isize, u32, u32),
}
pub struct Info {
    pub screens: Vec<Screen>,
    /// `None` when no screen can do it.
    pub hdr: Option<bool>,
}
pub enum Cmd {
    Refresh,
    Set(String, f32),
    Hdr(bool),
}

/// Asking a monitor takes tens of milliseconds, so it has a thread of its own, which ends when the sender is dropped.
/// Each answer is sent to `hwnd` as `msg`, with a boxed `Info`.
pub fn worker(hwnd: HWND, msg: u32) -> Sender<Cmd> {
    static ONE: Mutex<()> = Mutex::new(());
    let (tx, rx) = channel();
    let hwnd = hwnd as isize;
    let _ = std::thread::Builder::new().stack_size(128 * 1024).spawn(move || {
        // The one before may still have a last value to set.
        let _one = ONE.lock();
        work(rx, |i| unsafe {
            let p = Box::into_raw(Box::new(i));
            if PostMessageW(hwnd as HWND, msg, 0, p as isize) == 0 {
                drop(Box::from_raw(p));
            }
        });
    });
    tx
}
fn work(rx: Receiver<Cmd>, post: impl Fn(Info)) {
    let mut screens: Vec<Screen> = vec![];
    while let Ok(first) = rx.recv() {
        // A dragged slider sends many values; only the last one for each screen matters.
        let (mut look, mut hdr, mut set) = (false, None, vec![]);
        for c in std::iter::once(first).chain(rx.try_iter()) {
            match c {
                Cmd::Refresh => look = true,
                Cmd::Hdr(on) => hdr = Some(on),
                Cmd::Set(k, v) => {
                    set.retain(|s: &(String, f32)| s.0 != k);
                    set.push((k, v.clamp(0.0, 1.0)));
                }
            }
        }
        for (k, v) in set {
            if let Some(s) = screens.iter().find(|s| s.key == k) {
                look |= !write(&s.way, v);
            }
        }
        if let Some(on) = hdr {
            switch_hdr(on);
            // The picture is gone for a moment, and the monitor does not answer.
            std::thread::sleep(Duration::from_millis(1200));
            look = true;
        }
        if look {
            let i = read();
            screens = i.screens.clone();
            post(i);
        }
    }
}

fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: kind, size: size_of::<T>() as u32, adapterId: adapter, id }
}
fn paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    unsafe {
        let (mut n, mut k) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n, &mut k) != 0 {
            return vec![];
        }
        let mut paths = vec![std::mem::zeroed(); n as usize];
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![std::mem::zeroed(); k as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut n, paths.as_mut_ptr(), &mut k, modes.as_mut_ptr(), null_mut()) != 0 {
            return vec![];
        }
        paths.truncate(n as usize);
        paths
    }
}
fn built_in(t: &DISPLAYCONFIG_PATH_TARGET_INFO) -> bool {
    [
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
    ]
    .contains(&t.outputTechnology)
}
/// `\\.\DISPLAY1`, the handle, and whether it is the main one, for each screen.
fn monitors() -> Vec<(String, isize, bool)> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
        let mut i: MONITORINFOEXW = std::mem::zeroed();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut i as *mut _ as *mut MONITORINFO) != 0 {
            (*(out as *mut Vec<(String, isize, bool)>)).push((text(&i.szDevice), m as isize, i.monitorInfo.dwFlags & 1 != 0));
        }
        1
    }
    let mut v = vec![];
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(each), &mut v as *mut _ as isize) };
    v
}
fn read() -> Info {
    let (monitors, mut screens, mut hdr) = (monitors(), Vec::<(bool, Screen)>::new(), None);
    for p in paths() {
        let (s, t) = (p.sourceInfo, p.targetInfo);
        let (can, on) = hdr_state(&t);
        if can {
            hdr = Some(hdr == Some(true) || on);
        }
        let (device, name) = unsafe {
            let mut n: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
            n.header = header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, s.adapterId, s.id);
            DisplayConfigGetDeviceInfo(&mut n.header);
            let mut f: DISPLAYCONFIG_TARGET_DEVICE_NAME = std::mem::zeroed();
            f.header = header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, t.adapterId, t.id);
            DisplayConfigGetDeviceInfo(&mut f.header);
            (text(&n.viewGdiDeviceName), text(&f.monitorFriendlyDeviceName))
        };
        let Some(&(_, m, main)) = monitors.iter().find(|m| m.0 == device) else { continue };
        // Monitors that show the same are asked together over the cable.
        if screens.iter().any(|(_, s)| matches!(s.way, Way::Cable(o, ..) if o == m)) && !built_in(&t) {
            continue;
        }
        let found = if built_in(&t) {
            panel(None).map(|l| (Way::Panel, l))
        } else {
            // Some monitors take a brightness over the cable while they show HDR, and then do nothing with it.
            on.then(|| white(&t)).flatten().map(|l| (Way::White(t), l)).or_else(|| cable(m))
        };
        if let Some((way, level)) = found {
            let name = match name.is_empty() {
                true if built_in(&t) => "Built-in display".into(),
                true => "Display".into(),
                false => name,
            };
            screens.push((main, Screen { key: format!("{device}#{}", t.id), name, level, way }));
        }
    }
    Info { screens: in_order(screens), hdr }
}
/// The main screen comes last, nearest to the taskbar, and the others above it. Monitors of the same make get a number.
fn in_order(mut all: Vec<(bool, Screen)>) -> Vec<Screen> {
    all.sort_by_key(|s| s.0);
    let mut out: Vec<_> = all.into_iter().map(|s| s.1).collect();
    let names: Vec<_> = out.iter().map(|s| s.name.clone()).collect();
    for (i, s) in out.iter_mut().enumerate() {
        if names.iter().filter(|n| **n == s.name).count() > 1 {
            s.name = format!("{} ({})", names[i], names[..=i].iter().filter(|n| **n == names[i]).count());
        }
    }
    out
}
fn write(w: &Way, v: f32) -> bool {
    match w {
        Way::Panel => panel(Some(v)).is_some(),
        Way::White(t) => set_white(t, v),
        Way::Cable(m, lo, hi) => physical(*m, |h| unsafe { SetMonitorBrightness(h, lo + ((hi - lo) as f32 * v).round() as u32) != 0 }),
    }
}

// The laptop's own panel.
const QUERY: u32 = 0x23_0498;
const SET: u32 = 0x23_049C;
fn panel(set: Option<f32>) -> Option<f32> {
    unsafe {
        let h = CreateFileW(wide(r"\\.\LCD").as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut());
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut n = 0;
        let r = if let Some(v) = set {
            let p = (v * 100.0).round() as u8;
            let b = [3u8, p, p];
            (DeviceIoControl(h, SET, b.as_ptr() as _, 3, null_mut(), 0, &mut n, null_mut()) != 0).then_some(v)
        } else {
            // Which of the two counts, then the one on mains and the one on battery.
            let mut b = [0u8; 3];
            let ok = DeviceIoControl(h, QUERY, null(), 0, b.as_mut_ptr() as _, 3, &mut n, null_mut()) != 0 && n == 3;
            let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
            GetSystemPowerStatus(&mut s);
            let battery = b[0] == 2 || (b[0] != 1 && s.ACLineStatus == 0);
            ok.then(|| b[if battery { 2 } else { 1 }].min(100) as f32 / 100.0)
        };
        CloseHandle(h);
        r
    }
}

/// Whether `f` worked for at least one of the monitors behind a screen.
fn physical(m: isize, mut f: impl FnMut(HANDLE) -> bool) -> bool {
    unsafe {
        let mut n = 0;
        if GetNumberOfPhysicalMonitorsFromHMONITOR(m as HMONITOR, &mut n) == 0 || n == 0 {
            return false;
        }
        let mut v: Vec<PHYSICAL_MONITOR> = vec![std::mem::zeroed(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(m as HMONITOR, n, v.as_mut_ptr()) == 0 {
            return false;
        }
        let mut ok = false;
        for p in &v {
            ok |= f(p.hPhysicalMonitor);
        }
        DestroyPhysicalMonitors(n, v.as_ptr());
        ok
    }
}
fn cable(m: isize) -> Option<(Way, f32)> {
    let mut out = None;
    // Monitors miss a question now and then.
    for _ in 0..3 {
        physical(m, |h| unsafe {
            let (mut lo, mut now, mut hi) = (0, 0, 0);
            let ok = GetMonitorBrightness(h, &mut lo, &mut now, &mut hi) != 0 && hi > lo;
            if ok && out.is_none() {
                out = Some((Way::Cable(m, lo, hi), now.saturating_sub(lo) as f32 / (hi - lo) as f32));
            }
            ok
        });
        if out.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    out
}

/// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`, which tells HDR from a wide range of colours.
#[repr(C)]
struct ColorInfo {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    encoding: u32,
    bits: u32,
    mode: u32,
}
#[repr(C)]
struct SetWhite {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    white: u32,
    last: u8,
}
#[repr(C)]
struct SetState {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    on: u32,
}
const COLOR_INFO_2: i32 = 15;
const SET_HDR: i32 = 16;
const HDR: u32 = 2;
/// Not documented, though Twinkle Tray uses it too.
const SET_WHITE: i32 = 0xFFFF_FFEE_u32 as i32;

/// Whether a screen can show HDR, and whether it does.
fn hdr_state(t: &DISPLAYCONFIG_PATH_TARGET_INFO) -> (bool, bool) {
    unsafe {
        let mut c = ColorInfo { header: header::<ColorInfo>(COLOR_INFO_2, t.adapterId, t.id), flags: 0, encoding: 0, bits: 0, mode: 0 };
        if DisplayConfigGetDeviceInfo(&mut c.header) == 0 {
            return (c.flags & 16 != 0, c.mode == HDR);
        }
        // Windows before 24H2.
        let mut c: DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO = std::mem::zeroed();
        c.header = header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, t.adapterId, t.id);
        let v = if DisplayConfigGetDeviceInfo(&mut c.header) == 0 { c.Anonymous.value } else { 0 };
        (v & 1 != 0, v & 2 != 0)
    }
}
fn switch_hdr(on: bool) {
    for p in paths() {
        let t = p.targetInfo;
        let (can, is) = hdr_state(&t);
        if can && is != on {
            for kind in [SET_HDR, DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE] {
                let s = SetState { header: header::<SetState>(kind, t.adapterId, t.id), on: on as u32 };
                if unsafe { DisplayConfigSetDeviceInfo(&s.header) } == 0 {
                    break;
                }
            }
        }
    }
}
/// Counted in thousandths of 80 nits; the slider of Windows goes from 80 to 480 nits.
fn white(t: &DISPLAYCONFIG_PATH_TARGET_INFO) -> Option<f32> {
    let mut w: DISPLAYCONFIG_SDR_WHITE_LEVEL = unsafe { std::mem::zeroed() };
    w.header = header::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, t.adapterId, t.id);
    (unsafe { DisplayConfigGetDeviceInfo(&mut w.header) } == 0).then(|| (w.SDRWhiteLevel.saturating_sub(1000) as f32 / 5000.0).min(1.0))
}
fn set_white(t: &DISPLAYCONFIG_PATH_TARGET_INFO, v: f32) -> bool {
    let s = SetWhite { header: header::<SetWhite>(SET_WHITE, t.adapterId, t.id), white: 1000 + 50 * (v * 100.0).round() as u32, last: 1 };
    unsafe { DisplayConfigSetDeviceInfo(&s.header) == 0 }
}

#[cfg(test)]
pub fn example(key: &str, name: &str, level: f32) -> Screen {
    Screen { key: key.into(), name: name.into(), level, way: Way::Panel }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_main_screen_is_the_last_and_twins_have_numbers() {
        let v = in_order(vec![(true, example("a", "X", 0.1)), (false, example("b", "Y", 0.2)), (false, example("c", "X", 0.3))]);
        let v: Vec<_> = v.iter().map(|s| (s.key.as_str(), s.name.as_str())).collect();
        assert_eq!(v, [("b", "Y"), ("c", "X (1)"), ("a", "X (2)")]);
    }
}
