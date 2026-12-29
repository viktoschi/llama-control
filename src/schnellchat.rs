//! Schnellchat: ein kleines Chatfenster, das mit einer Tastenkombination aus jedem Programm aufgeht.
//!
//! Das Fenster ist ein eigener Prozess (`ui::schnellchat`), denn das Hauptfenster ist meistens zu. Hier wird die
//! Tastenkombination belegt und dem Fenster gewinkt: eine Zeile auf seiner Eingabe. Endet Llama Control, endet die
//! Eingabe und mit ihr das Fenster.

use crate::kern::{Art, Geteilt};
use crate::konfig::{self, Einstellungen};
use crate::{fenster, system, threads};
use std::io::Write;
use std::process::{Child, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_HOTKEY, WM_HOTKEY,
};

/// Zur Wahl: Name in den Einstellungen, Beschriftung und die Tasten, die mit der Leertaste zusammen gelten.
/// Strg + Alt fehlt mit Absicht: Das ist auf deutschen Tastaturen auch AltGr.
pub const TASTEN: [(&str, &str, HOT_KEY_MODIFIERS); 3] = [
    ("alt", "Alt + Leertaste", MOD_ALT),
    ("strg-umschalt", "Strg + Umschalt + Leertaste", MOD_CONTROL | MOD_SHIFT),
    ("strg", "Strg + Leertaste", MOD_CONTROL),
];

/// Platz in TASTEN plus 1; 0 = ausgeschaltet
static GEWAEHLT: AtomicUsize = AtomicUsize::new(0);
/// Diese Tastenkombination benutzt schon ein anderes Programm
static BELEGT: AtomicBool = AtomicBool::new(false);
/// das Chatfenster, solange es das gibt
static FENSTER: Mutex<Option<Child>> = Mutex::new(None);

pub fn starten(z: Geteilt) {
    einstellen(&konfig::einstellungen_laden());
    let thread = std::thread::Builder::new().name("schnellchat".into());
    let _ = thread.spawn(move || taste_halten(&z));
}

/// Nach jeder Aenderung der Einstellungen; gilt innerhalb einer Sekunde
pub fn einstellen(e: &Einstellungen) {
    GEWAEHLT.store(if e.schnellchat { gewaehlt(e) + 1 } else { 0 }, Ordering::Relaxed);
}

/// Platz der eingestellten Tastenkombination in TASTEN
pub fn gewaehlt(e: &Einstellungen) -> usize {
    TASTEN.iter().position(|t| t.0 == e.schnellchat_taste).unwrap_or(0)
}

pub fn belegt() -> bool {
    BELEGT.load(Ordering::Relaxed)
}

/// Chatfenster nach vorn holen; ist es das schon, verschwindet es
pub fn winken() -> Result<(), String> {
    let mut platz = threads::sperren(&FENSTER);
    if !platz.as_mut().is_some_and(|k| matches!(k.try_wait(), Ok(None))) {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        *platz = Some(system::befehl(exe).arg("--schnellchat").stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?);
    }
    let Some(kind) = platz.as_mut() else { return Ok(()) };
    // Nur wer die Taste bekommen hat, darf ein Fenster nach vorn holen, und das gibt er hier weiter
    unsafe { AllowSetForegroundWindow(kind.id()) };
    kind.stdin.as_mut().ok_or("ohne Eingabe")?.write_all(b"\n").map_err(|e| e.to_string())
}

/// Belegt die Tastenkombination und wartet auf sie. Im Vollbild gibt sie sie wieder her: In einem Spiel gehoeren alle
/// Tasten dem Spiel.
fn taste_halten(z: &Geteilt) {
    const NR: i32 = 1;
    let mut gehalten = 0;
    loop {
        let wunsch = Some(GEWAEHLT.load(Ordering::Relaxed)).filter(|n| *n > 0 && !fenster::vollbild()).unwrap_or(0);
        if wunsch != gehalten {
            if gehalten > 0 {
                unsafe { UnregisterHotKey(null_mut(), NR) };
            }
            let taste = wunsch.checked_sub(1).map(|i| TASTEN[i]);
            let geht = taste.is_none_or(|t| unsafe { RegisterHotKey(null_mut(), NR, t.2 | MOD_NOREPEAT, VK_SPACE as u32) } != 0);
            gehalten = if geht { wunsch } else { 0 };
            if !BELEGT.swap(!geht, Ordering::Relaxed) && !geht {
                let name = taste.map_or("", |t| t.1);
                z.log(format!("Schnellchat: {name} benutzt schon ein anderes Programm"), Art::Warn);
            }
        }
        let mut m: MSG = unsafe { std::mem::zeroed() };
        unsafe { MsgWaitForMultipleObjects(0, null(), 0, 1000, QS_HOTKEY) };
        while unsafe { PeekMessageW(&mut m, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) } != 0 {
            if !fenster::vollbild()
                && let Err(e) = winken()
            {
                z.log(format!("Schnellchat geht nicht auf: {e}"), Art::Warn);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn einstellungen_waehlen_die_taste() {
        let e = |an, taste: &str| Einstellungen { schnellchat: an, schnellchat_taste: taste.into(), ..Default::default() };
        assert_eq!([gewaehlt(&e(true, "")), gewaehlt(&e(true, "strg")), gewaehlt(&e(true, "gibt es nicht"))], [0, 2, 0]);
        assert!(TASTEN.iter().all(|t| t.2 != MOD_CONTROL | MOD_ALT), "AltGr");
    }
}
