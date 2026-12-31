//! A small monitor in the tray. A click opens a small window like those of Windows 11, with the brightness of each screen, night
//! light and HDR. While it is closed, nothing runs and nothing is kept but the icon.
#![windows_subsystem = "windows"]
#![allow(clippy::missing_safety_doc)]
mod display;
mod night;
mod paint;
mod reg;
mod startup;

use display::{Cmd, Info, Screen};
use paint::{Align, Blur, Canvas, Font};
use reg::wide;
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::mpsc::Sender;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: *const u16 = w!("DimmerFlyout");
const TRAY: u32 = WM_APP + 1;
const INFO: u32 = WM_APP + 2;
const OPEN: u32 = WM_APP + 3;
const SLIDE: usize = 1;
const RETRY: usize = 2;
const MONITOR: char = '\u{E7F4}';
const MENU_START: usize = 1;
const MENU_SETTINGS: usize = 2;
const MENU_EXIT: usize = 3;
const PERSONAL: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const ACCENT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent";

// Sizes in units of 1/96 inch, as in the quick settings of Windows.
const WIDTH: f32 = 360.0;
const EDGE: f32 = 24.0;
const MARGIN: f32 = 12.0;
const TOP: f32 = 14.0;
const ROW: f32 = 64.0;
const TRACK: (f32, f32) = (62.0, 292.0);
const TILE: (f32, f32) = (96.0, 48.0);
const BELOW: f32 = 48.0 + 34.0 + 12.0;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Slider(usize),
    Night,
    Hdr,
    Settings,
}

#[derive(Default)]
struct App {
    screens: RefCell<Vec<Screen>>,
    hdr: Cell<Option<bool>>,
    night: Cell<Option<bool>>,
    /// The monitors have answered at least once.
    known: Cell<bool>,
    /// Something was set since the window opened, so what is shown is newer than an answer that comes late.
    touched: Cell<bool>,
    open: Cell<bool>,
    work: RefCell<Option<Sender<Cmd>>>,
    canvas: RefCell<Option<Canvas>>,
    behind: RefCell<Option<Blur>>,
    scale: Cell<f32>,
    /// Where the window rests, and when it began to slide there.
    place: Cell<(i32, i32)>,
    began: Cell<u64>,
    hot: Cell<Option<Part>>,
    down: Cell<Option<Part>>,
    /// Shown only once a key was used.
    focus: Cell<Option<Part>>,
    hidden: Cell<u64>,
    /// The click that closed the window must not open it again.
    closing: Cell<bool>,
    icon: Cell<HICON>,
    taskbar: Cell<u32>,
}
thread_local!(static APP: App = App { icon: Cell::new(null_mut()), ..Default::default() });

fn dark() -> bool {
    reg::get_u32(PERSONAL, "SystemUsesLightTheme") != Some(1)
}
fn accent(dark: bool) -> u32 {
    let at = if dark { 4 } else { 16 };
    match reg::get(ACCENT, "AccentPalette").as_deref().and_then(|p| p.get(at..at + 3)) {
        Some(c) => 0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32,
        None if dark => 0xFF4C_C2FF,
        None => 0xFF00_5FB8,
    }
}
fn faded(color: u32, by: f32) -> u32 {
    (color & 0xFF_FFFF) | (((color >> 24) as f32 * by) as u32) << 24
}

impl App {
    fn rows(&self) -> usize {
        self.screens.borrow().len().max(1)
    }
    fn height(&self) -> f32 {
        TOP + ROW * self.rows() as f32 + 10.0 + BELOW
    }
    fn parts(&self) -> Vec<Part> {
        let mut v: Vec<_> = (0..self.screens.borrow().len()).map(Part::Slider).collect();
        v.push(Part::Night);
        if self.hdr.get().is_some() {
            v.push(Part::Hdr);
        }
        v.push(Part::Settings);
        v
    }
    /// x, y, width and height.
    fn area(&self, p: Part) -> [f32; 4] {
        let y = TOP + ROW * self.rows() as f32 + 10.0;
        let tile = |i: f32| [EDGE + i * (TILE.0 + 12.0), y, TILE.0, TILE.1];
        match p {
            Part::Slider(i) => [TRACK.0 - 12.0, TOP + ROW * i as f32 + 24.0, TRACK.1 - TRACK.0 + 24.0, 36.0],
            Part::Night => tile(0.0),
            Part::Hdr => tile(1.0),
            Part::Settings => tile(2.0),
        }
    }
    fn at(&self, x: f32, y: f32) -> Option<Part> {
        self.parts().into_iter().find(|&p| {
            let [l, t, w, h] = self.area(p);
            x >= l && x < l + w && y >= t && y < t + h
        })
    }

    fn draw(&self) {
        let c = self.canvas.borrow();
        let Some(c) = c.as_ref() else { return };
        let dark = dark();
        let accent = accent(dark);
        let (ink, dim, off, line, on_ink, rail, knob) = if dark {
            (0xFFFF_FFFF, 0xC8FF_FFFF, 0x12FF_FFFF, 0x14FF_FFFF, 0xFF00_0000, 0x8BFF_FFFF, 0xFF45_4545)
        } else {
            (0xE400_0000, 0x9E00_0000, 0xB3FF_FFFF, 0x1600_0000, 0xFFFF_FFFF, 0x7200_0000, 0xFFFF_FFFF)
        };
        c.back(self.behind.borrow().as_ref(), if dark { 0x20 } else { 0xF3 });
        let screens = self.screens.borrow();
        if screens.is_empty() {
            let s = if self.known.get() { "No adjustable display found.\nTurn on DDC/CI in the monitor's own menu." } else { "Looking for displays…" };
            c.text(s, [EDGE, TOP, WIDTH - EDGE * 2.0, ROW], Font::Small, Align::Center, dim);
        }
        for (i, s) in screens.iter().enumerate() {
            let me = Some(Part::Slider(i));
            let y = TOP + ROW * i as f32;
            let mid = y + 42.0;
            let x = TRACK.0 + (TRACK.1 - TRACK.0) * s.level;
            c.text(&s.name, [EDGE - 2.0, y, WIDTH - EDGE * 2.0, 22.0], Font::Small, Align::Left, dim);
            c.text("\u{E706}", [EDGE - 6.0, mid - 14.0, 28.0, 28.0], Font::Icon, Align::Center, ink);
            c.fill([TRACK.0, mid - 2.0, TRACK.1 - TRACK.0, 4.0], 2.0, rail);
            if x - TRACK.0 > 1.0 {
                c.fill([TRACK.0, mid - 2.0, x - TRACK.0, 4.0], 2.0, accent);
            }
            c.disc(x, mid, 10.5, if dark { 0x3000_0000 } else { 0x2800_0000 });
            c.disc(x, mid, 10.0, knob);
            let r = if self.down.get() == me {
                5.0
            } else if self.hot.get() == me {
                7.0
            } else {
                6.0
            };
            c.disc(x, mid, r, accent);
            let n = format!("{}", (s.level * 100.0).round());
            c.text(&n, [TRACK.1 + 8.0, mid - 14.0, WIDTH - EDGE - TRACK.1 - 4.0, 28.0], Font::Text, Align::Right, ink);
        }
        let hdr = self.hdr.get();
        let tiles = [
            (Part::Night, "\u{E708}", "Night light", self.night.get() == Some(true), true),
            (Part::Hdr, "HDR", if hdr.is_some() || !self.known.get() { "HDR" } else { "Not supported" }, hdr == Some(true), hdr.is_some()),
            (Part::Settings, "\u{E713}", "Display settings", false, true),
        ];
        for (p, sign, name, on, can) in tiles {
            let r = self.area(p);
            let (hot, down) = (self.hot.get() == Some(p), self.down.get() == Some(p));
            let back = match (on, hot, down) {
                (true, _, true) => faded(accent, 0.8),
                (true, true, _) => faded(accent, 0.9),
                (true, ..) => accent,
                (_, _, true) => faded(off, 0.55),
                (_, true, _) if dark => 0x18FF_FFFF,
                (_, true, _) => faded(off, 0.75),
                _ => off,
            };
            c.fill(r, 4.0, back);
            c.frame(r, 4.0, 1.0, line);
            let by = if can { 1.0 } else { 0.36 };
            let font = if p == Part::Hdr { Font::Bold } else { Font::Icon };
            c.text(sign, r, font, Align::Center, faded(if on { on_ink } else { ink }, by));
            c.text(name, [r[0] - 6.0, r[1] + r[3] + 6.0, r[2] + 12.0, 20.0], Font::Small, Align::Center, faded(ink, by));
        }
        if let Some(p) = self.focus.get() {
            let [x, y, w, h] = self.area(p);
            c.frame([x - 3.0, y - 3.0, w + 6.0, h + 6.0], 6.0, (2.0 * self.scale.get()).round(), ink);
        }
    }
    fn send(&self, c: Cmd) {
        if let Some(w) = self.work.borrow().as_ref() {
            let _ = w.send(c);
        }
    }
    fn set(&self, i: usize, v: f32) {
        let v = (v.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        let mut s = self.screens.borrow_mut();
        let Some(s) = s.get_mut(i).filter(|s| s.level != v) else { return };
        s.level = v;
        self.touched.set(true);
        self.send(Cmd::Set(s.key.clone(), v));
    }
    fn level(&self, i: usize) -> f32 {
        self.screens.borrow().get(i).map_or(0.0, |s| s.level)
    }
}

fn redraw(h: HWND) {
    APP.with(|a| a.draw());
    unsafe { InvalidateRect(h, null(), 0) };
}
fn press(h: HWND, p: Part) {
    match p {
        Part::Slider(_) => return,
        Part::Night => match night::get() {
            Some(on) => {
                night::set(!on);
                APP.with(|a| a.night.set(night::get()));
            }
            // Windows has no record of it before it was used once.
            None => return settings(h, w!("ms-settings:nightlight")),
        },
        Part::Hdr => APP.with(|a| {
            if let Some(on) = a.hdr.get() {
                a.hdr.set(Some(!on));
                // The brightness of HDR is another one.
                a.touched.set(false);
                a.send(Cmd::Hdr(!on));
            }
        }),
        Part::Settings => return settings(h, w!("ms-settings:display")),
    }
    redraw(h);
}
fn settings(h: HWND, what: *const u16) {
    unsafe { ShellExecuteW(null_mut(), w!("open"), what, null(), null(), SW_SHOWNORMAL) };
    hide(h);
}

fn tray(h: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 1, ..unsafe { std::mem::zeroed() } }
}
/// Puts the icon in the tray, or brings it up to date.
fn put_icon(h: HWND, new: bool) {
    unsafe {
        let mut d = tray(h);
        d.uFlags = NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP | NIF_ICON;
        d.uCallbackMessage = TRAY;
        let icon = {
            let dpi = GetDpiForWindow(FindWindowW(w!("Shell_TrayWnd"), null())).max(96);
            let n = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            let c = Canvas::new(n, n, n as f32 / 16.0);
            c.clear();
            c.sign(MONITOR, if dark() { 0xFFFF_FFFF } else { 0xFF00_0000 });
            c.icon()
        };
        d.hIcon = icon;
        let tip = APP.with(|a| match &a.screens.borrow()[..] {
            [] => "Brightness".into(),
            all => all.iter().map(|s| format!("{}: {}%", s.name, (s.level * 100.0).round())).collect::<Vec<_>>().join("\n"),
        });
        for (to, c) in d.szTip[..127].iter_mut().zip(tip.encode_utf16()) {
            *to = c;
        }
        if new {
            Shell_NotifyIconW(NIM_DELETE, &d);
            if Shell_NotifyIconW(NIM_ADD, &d) != 0 {
                d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &d);
                KillTimer(h, RETRY);
            } else {
                // Just after the start of Windows there may be no taskbar yet.
                SetTimer(h, RETRY, 2000, None);
            }
        } else {
            Shell_NotifyIconW(NIM_MODIFY, &d);
        }
        let old = APP.with(|a| a.icon.replace(icon));
        if !old.is_null() {
            DestroyIcon(old);
        }
    }
}

/// Finds the size and the place for the window, on the screen that has the icon.
fn arrange(h: HWND) {
    unsafe {
        let id = NOTIFYICONIDENTIFIER { cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: h, uID: 1, guidItem: std::mem::zeroed() };
        let mut r: RECT = std::mem::zeroed();
        let m = match Shell_NotifyIconGetRect(&id, &mut r) {
            0 => MonitorFromRect(&r, MONITOR_DEFAULTTOPRIMARY),
            _ => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
        };
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
        GetMonitorInfoW(m, &mut i);
        let (mut dpi, mut y) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
        let k = dpi as f32 / 96.0;
        let px = |v: f32| (v * k).round() as i32;
        let (rw, y) = APP.with(|a| {
            a.scale.set(k);
            let (rw, rh) = (px(WIDTH), px(a.height()));
            let (x, y) = (i.rcWork.right - rw - px(MARGIN), i.rcWork.bottom - rh - px(MARGIN));
            a.place.set((x, y));
            let mut c = a.canvas.borrow_mut();
            if c.as_ref().is_none_or(|c| (c.w, c.h) != (rw, rh)) {
                *c = Some(Canvas::new(rw, rh, k));
            }
            (rw, rh)
        });
        let ((x, top), sliding) = APP.with(|a| (a.place.get(), a.began.get() != 0));
        SetWindowPos(h, HWND_TOPMOST, x, if sliding { top + px(MARGIN) } else { top }, rw, y, SWP_NOACTIVATE | SWP_NOCOPYBITS);
    }
}
fn show(h: HWND) {
    if APP.with(|a| a.open.get()) {
        return;
    }
    unsafe {
        let mut smooth = 1;
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut smooth as *mut i32 as _, 0);
        APP.with(|a| {
            a.open.set(true);
            a.touched.set(false);
            a.night.set(night::get());
            a.hot.set(None);
            a.down.set(None);
            a.focus.set(None);
            a.began.set(if smooth != 0 { GetTickCount64() } else { 0 });
            let w = display::worker(h, INFO);
            let _ = w.send(Cmd::Refresh);
            *a.work.borrow_mut() = Some(w);
        });
        let d = dark() as i32;
        DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &d as *const i32 as _, 4);
        arrange(h);
        // The window is still hidden, so this is what lies behind it.
        APP.with(|a| {
            // Unless transparency is switched off in Windows.
            if reg::get_u32(PERSONAL, "EnableTransparency") != Some(0) {
                let (x, y) = a.place.get();
                *a.behind.borrow_mut() = a.canvas.borrow().as_ref().map(|c| Blur::of_screen(x, y, c.w, c.h));
            }
        });
        redraw(h);
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
        if smooth != 0 {
            SetTimer(h, SLIDE, 10, None);
        }
    }
}
fn hide(h: HWND) {
    if !APP.with(|a| a.open.replace(false)) {
        return;
    }
    unsafe {
        KillTimer(h, SLIDE);
        ReleaseCapture();
        ShowWindow(h, SW_HIDE);
        APP.with(|a| {
            a.hidden.set(GetTickCount64());
            *a.work.borrow_mut() = None;
            *a.canvas.borrow_mut() = None;
            *a.behind.borrow_mut() = None;
        });
        put_icon(h, false);
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
fn menu(h: HWND, x: i32, y: i32) {
    unsafe {
        let m = CreatePopupMenu();
        AppendMenuW(m, if startup::enabled() { MF_CHECKED } else { 0 }, MENU_START, w!("Start with Windows"));
        AppendMenuW(m, 0, MENU_SETTINGS, w!("Display settings"));
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(m, 0, MENU_EXIT, w!("Exit"));
        // Without this the menu stays when one clicks beside it.
        SetForegroundWindow(h);
        let n = TrackPopupMenuEx(m, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY, x, y, h, null());
        DestroyMenu(m);
        match n as usize {
            MENU_START => startup::enable(!startup::enabled()),
            MENU_SETTINGS => settings(h, w!("ms-settings:display")),
            MENU_EXIT => drop(DestroyWindow(h)),
            _ => {}
        }
    }
}

fn key(h: HWND, k: u16) {
    let (parts, focus) = APP.with(|a| (a.parts(), a.focus.get()));
    let at = focus.and_then(|f| parts.iter().position(|&p| p == f));
    let step = |by: f32| {
        APP.with(|a| {
            // Without a choice it is the main screen.
            let i = if let Some(Part::Slider(i)) = focus { i } else { a.rows() - 1 };
            a.set(i, a.level(i) + by);
        });
    };
    let on_tile = !matches!(focus, None | Some(Part::Slider(_)));
    let go = |by: isize| {
        let n = parts.len() as isize;
        let to = at.map_or(if by > 0 { 0 } else { n - 1 }, |i| (i as isize + by).rem_euclid(n));
        APP.with(|a| a.focus.set(Some(parts[to as usize])));
    };
    match k {
        VK_ESCAPE => return hide(h),
        VK_TAB => go(if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 { -1 } else { 1 }),
        VK_LEFT if on_tile => go(-1),
        VK_RIGHT if on_tile => go(1),
        VK_LEFT | VK_DOWN if !on_tile => step(-0.02),
        VK_RIGHT | VK_UP if !on_tile => step(0.02),
        VK_SPACE | VK_RETURN => {
            if let Some(p) = focus {
                return press(h, p);
            }
        }
        _ => return,
    }
    redraw(h);
}
fn point(l: LPARAM) -> (f32, f32) {
    let k = APP.with(|a| a.scale.get());
    (l as i16 as f32 / k, (l >> 16) as i16 as f32 / k)
}
fn drag(x: f32) {
    APP.with(|a| {
        if let Some(Part::Slider(i)) = a.down.get() {
            a.set(i, (x - TRACK.0) / (TRACK.1 - TRACK.0));
        }
    });
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut p: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut p);
            APP.with(|a| {
                if let Some(c) = a.canvas.borrow().as_ref() {
                    c.show(dc);
                }
            });
            EndPaint(h, &p);
        }
        WM_ERASEBKGND => return 1,
        WM_ACTIVATE if wp & 0xFFFF == WA_INACTIVE as usize => hide(h),
        TRAY => match l as u32 & 0xFFFF {
            WM_LBUTTONDOWN => APP.with(|a| a.closing.set(GetTickCount64() - a.hidden.get() < 300)),
            NIN_SELECT | 0x401 => {
                if !APP.with(|a| a.closing.replace(false)) {
                    show(h);
                }
            }
            WM_CONTEXTMENU => menu(h, wp as i16 as i32, (wp >> 16) as i16 as i32),
            _ => {}
        },
        OPEN => show(h),
        INFO => {
            let i = Box::from_raw(l as *mut Info);
            let open = APP.with(|a| {
                a.known.set(true);
                a.hdr.set(i.hdr);
                let mut new = i.screens;
                if a.touched.get() {
                    for s in &mut new {
                        if let Some(o) = a.screens.borrow().iter().find(|o| o.key == s.key) {
                            s.level = o.level;
                        }
                    }
                }
                *a.screens.borrow_mut() = new;
                a.open.get()
            });
            if open {
                arrange(h);
                redraw(h);
            } else {
                put_icon(h, false);
                SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
        }
        WM_TIMER if wp == RETRY => put_icon(h, true),
        WM_TIMER if wp == SLIDE => {
            let (x, y, k, t) = APP.with(|a| (a.place.get().0, a.place.get().1, a.scale.get(), (GetTickCount64() - a.began.get()) as f32 / 160.0));
            let left = (1.0 - t).clamp(0.0, 1.0).powi(3) * MARGIN * k;
            SetWindowPos(h, null_mut(), x, y + left.round() as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            if t >= 1.0 {
                APP.with(|a| a.began.set(0));
                KillTimer(h, SLIDE);
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(l);
            let changed = APP.with(|a| {
                let p = a.down.get().filter(|p| matches!(p, Part::Slider(_))).or_else(|| a.at(x, y));
                a.hot.replace(p) != p
            });
            let dragging = APP.with(|a| matches!(a.down.get(), Some(Part::Slider(_))));
            drag(x);
            if changed || dragging {
                redraw(h);
            }
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
        }
        WM_MOUSELEAVE => {
            APP.with(|a| a.hot.set(None));
            redraw(h);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = point(l);
            APP.with(|a| {
                a.focus.set(None);
                a.down.set(a.at(x, y));
            });
            SetCapture(h);
            drag(x);
            redraw(h);
        }
        WM_LBUTTONUP => {
            let (x, y) = point(l);
            let hit = APP.with(|a| a.down.take().filter(|&p| a.at(x, y) == Some(p)));
            ReleaseCapture();
            redraw(h);
            if let Some(p) = hit {
                press(h, p);
            }
        }
        WM_CAPTURECHANGED => APP.with(|a| a.down.set(None)),
        WM_MOUSEWHEEL => {
            // Over the slider of a second screen it is that one.
            let mut p = POINT { x: l as i16 as i32, y: (l >> 16) as i16 as i32 };
            ScreenToClient(h, &mut p);
            APP.with(|a| {
                let y = p.y as f32 / a.scale.get();
                let i = (((y - TOP) / ROW).max(0.0) as usize).min(a.rows() - 1);
                a.set(i, a.level(i) + (wp >> 16) as i16 as f32 / 120.0 * 0.05);
            });
            redraw(h);
        }
        WM_KEYDOWN => key(h, wp as u16),
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            if m == WM_DISPLAYCHANGE {
                APP.with(|a| a.send(Cmd::Refresh));
            }
            if APP.with(|a| a.open.get()) {
                arrange(h);
                redraw(h);
            }
            put_icon(h, false);
        }
        // Alt+F4 closes the window, and not the program.
        WM_CLOSE if APP.with(|a| a.open.get()) => hide(h),
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &tray(h));
            PostQuitMessage(0);
        }
        _ if m != 0 && m == APP.with(|a| a.taskbar.get()) => put_icon(h, true),
        _ => return DefWindowProcW(h, m, wp, l),
    }
    0
}

fn main() {
    unsafe {
        let quiet = std::env::args().any(|a| a == startup::QUIET);
        let _one = CreateMutexW(null(), 0, w!("Local\\DimmerIsRunning"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // It runs already: opening it again shows its window.
            let h = FindWindowW(CLASS, null());
            if !h.is_null() && !quiet {
                let mut id = 0;
                GetWindowThreadProcessId(h, &mut id);
                AllowSetForegroundWindow(id);
                PostMessageW(h, OPEN, 0, 0);
            }
            return;
        }
        startup::prepare();
        // Menus in the colours of the taskbar. Windows has this only by number.
        let ux = LoadLibraryExW(w!("uxtheme.dll"), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if let Some(f) = GetProcAddress(ux, 135 as *const u8) {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(i32) -> i32>(f)(1);
        }
        let me = GetModuleHandleW(null());
        let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: me, hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: CLASS, style: CS_DBLCLKS, ..std::mem::zeroed() };
        RegisterClassW(&class);
        let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, CLASS, wide("Dimmer").as_ptr(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), me, null());
        if h.is_null() {
            return;
        }
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &DWMWCP_ROUND as *const i32 as _, 4);
        APP.with(|a| a.taskbar.set(RegisterWindowMessageW(w!("TaskbarCreated"))));
        put_icon(h, true);
        if quiet {
            // Asked once, so that the first click has something to show.
            let _ = display::worker(h, INFO).send(Cmd::Refresh);
        } else {
            show(h);
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_icon_is_sharp_and_whole() {
        for n in [16, 20, 24, 32] {
            let c = Canvas::new(n, n, n as f32 / 16.0);
            c.clear();
            c.sign(MONITOR, 0xFFFF_FFFF);
            let p = c.opaque();
            for l in p.chunks(n as usize) {
                println!("{}", l.iter().map(|a| [" .", " +", " o", "##"][*a as usize / 64]).collect::<String>());
            }
            // The upper edge of the monitor is a sharp line, and there is a foot at the end.
            assert!(p[n as usize / 2] > 200 && p[(n * n - n / 2) as usize] > 200);
            assert!(p[(n * n / 2 - n / 2) as usize] == 0, "nothing in the middle");
        }
    }
    #[test]
    fn each_screen_has_its_own_slider() {
        let a = App::default();
        let (tx, rx) = std::sync::mpsc::channel();
        *a.work.borrow_mut() = Some(tx);
        *a.screens.borrow_mut() = vec![display::example("b", "Second monitor", 0.7), display::example("a", "Main monitor", 0.2)];
        a.known.set(true);
        a.hdr.set(Some(false));
        a.scale.set(1.0);
        for i in 0..2 {
            let [x, y, w, h] = a.area(Part::Slider(i));
            assert!(a.at(x + w / 2.0, y + h / 2.0) == Some(Part::Slider(i)));
        }
        a.set(0, 0.55);
        assert_eq!((a.level(0), a.level(1)), (0.55, 0.2));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Set(k, v)) if k == "b" && v == 0.55));
        *a.canvas.borrow_mut() = Some(Canvas::new(WIDTH as i32, a.height() as i32, 1.0));
        a.draw();
        a.canvas.borrow().as_ref().unwrap().save("target/two-screens.bmp");
    }
}
