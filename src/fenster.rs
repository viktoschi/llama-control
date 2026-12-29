//! Griff auf das Hauptfenster fuer die Threads, die nicht zeichnen (Kern, Infobereich, API), und was sich an Fenstern
//! nur direkt ueber Windows machen laesst.

use crate::{konfig, system, threads};
use eframe::egui;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, IsZoomed, SW_HIDE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

/// Was Infobereich und API vom Fenster wollen
pub enum Wunsch {
    Zeigen,
    DunkelUmschalten,
    Beenden,
}

#[derive(Clone)]
pub struct Fenster {
    wuensche: Sender<Wunsch>,
    /// None, bis es das Fenster gibt
    ctx: Arc<Mutex<Option<egui::Context>>>,
}

impl Fenster {
    /// Griff und das Gegenstueck, aus dem das Fenster die Wuensche liest
    pub fn neu() -> (Fenster, Receiver<Wunsch>) {
        let (wuensche, rx) = channel();
        (Fenster { wuensche, ctx: Default::default() }, rx)
    }

    /// Das Fenster ist da
    pub fn verbinden(&self, ctx: egui::Context) {
        *threads::sperren(&self.ctx) = Some(ctx);
    }

    pub fn bitten(&self, wunsch: Wunsch) {
        let _ = self.wuensche.send(wunsch);
        self.wecken();
    }

    /// Neu zeichnen lassen, weil sich etwas geaendert hat
    pub fn wecken(&self) {
        if let Some(ctx) = threads::sperren(&self.ctx).as_ref() {
            ctx.request_repaint();
        }
    }
}

// ---------------------------------------------------------------- Fenster dieses Prozesses

/// Fenster dieses Prozesses mit diesem Titel; None, wenn es noch keins gibt
fn finden(titel: &str) -> Option<HWND> {
    let titel = system::breit(titel);
    let mut h = std::ptr::null_mut();
    loop {
        // auch andere Programme koennen Fenster mit diesem Titel haben
        h = unsafe { FindWindowExW(std::ptr::null_mut(), h, std::ptr::null(), titel.as_ptr()) };
        if h.is_null() {
            return None;
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if pid == std::process::id() {
            return Some(h);
        }
    }
}

/// Fenster direkt ueber Windows zeigen oder verbergen; false, wenn es noch keins gibt.
/// egui/winit ignoriert das Ausblenden direkt nach dem Start, daher dieser Weg.
pub fn zeigen(titel: &str, zeigen: bool) -> bool {
    let Some(h) = finden(titel) else { return false };
    unsafe {
        if zeigen {
            ShowWindow(h, SW_SHOWNORMAL);
            SetForegroundWindow(h);
        } else {
            ShowWindow(h, SW_HIDE);
        }
    }
    true
}

/// Zeigt das Fenster und gibt ihm die Tasten. Nur wenn man es selbst gerade verlangt hat, denn es unterbricht jeden anderen.
pub fn nach_vorn(titel: &str) {
    if !zeigen(titel, true) || vorn(titel) {
        return;
    }
    // Windows laesst nur das Programm nach vorn, das zuletzt eine Eingabe bekam. Die Taste ging aber an einen anderen
    // Prozess. Eine Mausbewegung um nichts zaehlt als Eingabe und bewirkt sonst nichts.
    let mut maus: INPUT = unsafe { std::mem::zeroed() };
    maus.r#type = INPUT_MOUSE;
    unsafe { SendInput(1, &maus, size_of::<INPUT>() as i32) };
    zeigen(titel, true);
}

/// Ist das Hauptfenster offen? (minimiert zaehlt auch)
pub fn sichtbar() -> bool {
    finden(konfig::NAME).is_some_and(|h| unsafe { IsWindowVisible(h) } != 0)
}

/// Ist es das Fenster, in das gerade getippt wird?
pub fn vorn(titel: &str) -> bool {
    finden(titel).is_some_and(|h| h == unsafe { GetForegroundWindow() })
}

/// Macht daraus ein Nebenfenster mit runden Ecken, ohne Platz in der Taskleiste und bei Alt + Tab. Danach ist es verborgen.
pub fn nebenfenster(titel: &str) {
    let Some(h) = finden(titel) else { return };
    unsafe {
        // wirkt erst, wenn das Fenster neu aufgeht
        ShowWindow(h, SW_HIDE);
        let art = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        SetWindowLongW(h, GWL_EXSTYLE, (art & !WS_EX_APPWINDOW | WS_EX_TOOLWINDOW) as i32);
        // Windows 10 kennt das nicht und laesst die Ecken eckig
        let rund = DWMWCP_ROUND;
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const rund).cast(), size_of_val(&rund) as u32);
    }
}

/// Bringt ein Fenster ohne Rahmen auf den Bildschirm mit der Maus: waagerecht in die Mitte, oben etwas Platz.
/// Steht es dort schon, bleibt es, wo es ist.
pub fn zur_maus(titel: &str) {
    let Some(h) = finden(titel) else { return };
    unsafe {
        let mut maus: POINT = std::mem::zeroed();
        GetCursorPos(&mut maus);
        let ziel = MonitorFromPoint(maus, MONITOR_DEFAULTTONEAREST);
        if MonitorFromWindow(h, MONITOR_DEFAULTTONULL) == ziel {
            return;
        }
        let platz = bildschirm(ziel).rcWork;
        // zweimal: Ist der Bildschirm anders skaliert, aendert Windows beim ersten Mal erst die Groesse
        for _ in 0..2 {
            let r = lage(h);
            let x = platz.left + ((platz.right - platz.left) - (r.right - r.left)) / 2;
            let y = platz.top + (platz.bottom - platz.top) / 5;
            SetWindowPos(h, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

// ---------------------------------------------------------------- Was gerade vorn ist

/// Fuellt das Fenster im Vordergrund den ganzen Bildschirm, wie ein Spiel oder Film?
pub fn vollbild() -> bool {
    unsafe {
        let h = GetForegroundWindow();
        let mut klasse = [0u16; 32];
        let laenge = GetClassNameW(h, klasse.as_mut_ptr(), klasse.len() as i32);
        let klasse = String::from_utf16_lossy(&klasse[..laenge.max(0) as usize]);
        // der Desktop ist auch so gross
        if h.is_null() || ["Progman", "WorkerW"].contains(&klasse.as_str()) {
            return false;
        }
        // Ein maximiertes Fenster ragt ringsum etwas hinaus; bei ausgeblendeter Taskleiste sieht das genauso aus
        let maximiert = IsZoomed(h) != 0 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION;
        let (r, b) = (lage(h), bildschirm(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST)).rcMonitor);
        !maximiert && r.left <= b.left && r.top <= b.top && r.right >= b.right && r.bottom >= b.bottom
    }
}

fn lage(h: HWND) -> RECT {
    unsafe {
        let mut r = std::mem::zeroed();
        GetWindowRect(h, &mut r);
        r
    }
}

fn bildschirm(m: HMONITOR) -> MONITORINFO {
    unsafe {
        let mut b = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
        GetMonitorInfoW(m, &mut b);
        b
    }
}
