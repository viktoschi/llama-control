//! Arbeitsspeicher und Grafikspeicher. Alle Groessen in MiB, fuer die Anzeige in GB.

use crate::system;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ};

/// Bytes je MiB
pub const MIB: f64 = 1_048_576.0;

/// Speicher des PCs; ohne NVIDIA-Karte sind die GPU-Werte 0
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Speicher {
    pub gpu_gesamt: f64,
    pub gpu_belegt: f64,
    pub gpu_frei: f64,
    pub ram_gesamt: f64,
    pub ram_frei: f64,
    pub zusage: Zusage,
}

/// Was Windows allen Programmen zusammen noch zusagen kann. Jede Zusage muss in den Arbeitsspeicher oder in die
/// Auslagerungsdatei passen, und Grafikspeicher zaehlt voll mit: Fuer ein Modell mit 21 GB auf der GPU haelt Windows auch
/// hier 21 GB zurueck. Ist nichts mehr uebrig, stuerzen Programme ab, selbst wenn im Arbeitsspeicher noch Platz ist.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Zusage {
    /// sofort; 0 = unbekannt
    pub frei: f64,
    /// um so viel kann die Auslagerungsdatei noch wachsen
    pub wachstum: f64,
    /// Laufwerk, auf dem ihr der Platz dafuer fehlt
    pub volles_laufwerk: Option<char>,
}

impl Speicher {
    /// Lage in diesem Augenblick
    pub fn jetzt() -> Speicher {
        #[cfg(debug_assertions)]
        if let Some(s) = zum_testen() {
            return s;
        }
        let (gpu_gesamt, gpu_belegt, gpu_frei) = gpu().unwrap_or_default();
        let (ram_gesamt, ram_frei, frei) = ram().unwrap_or_default();
        let (wachstum, volles_laufwerk) = auslagerung_waechst_um(ram_gesamt);
        Speicher { gpu_gesamt, gpu_belegt, gpu_frei, ram_gesamt, ram_frei, zusage: Zusage { frei, wachstum, volles_laufwerk } }
    }

    /// Lage, wenn ein Modell, das so viel belegt, beendet ist
    pub fn ohne_modell(self, gpu: f64, ram: f64) -> Speicher {
        let mut zusage = self.zusage;
        if zusage.frei > 0.0 {
            zusage.frei += gpu + ram;
        }
        Speicher { gpu_frei: self.gpu_frei + gpu, ram_frei: self.ram_frei + ram, zusage, ..self }
    }

    /// Was einem Modell an gewoehnlichen Tagen bleibt, auch wenn gerade ein anderes Programm viel belegt: Windows
    /// braucht rund 1,5 GB der Grafikkarte und zusammen mit dem Browser zwei Fuenftel des Arbeitsspeichers
    pub fn an_gewoehnlichen_tagen(self) -> Speicher {
        let gpu_frei = self.gpu_frei.max(self.gpu_gesamt - 1536.0).max(0.0);
        Speicher { gpu_frei, ram_frei: self.ram_frei.max(self.ram_gesamt * 0.6), zusage: Zusage::default(), ..self }
    }
}

/// Feste Werte statt der echten: LLAMA_TEST_SPEICHER=gpu_frei,gpu_gesamt,ram_frei,ram_gesamt[,zusage_frei] (MiB)
#[cfg(debug_assertions)]
fn zum_testen() -> Option<Speicher> {
    let text = std::env::var("LLAMA_TEST_SPEICHER").ok()?;
    let w: Vec<f64> = text.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    let [gpu_frei, gpu_gesamt, ram_frei, ram_gesamt, ref rest @ ..] = w[..] else { return None };
    let zusage = Zusage { frei: rest.first().copied().unwrap_or_default(), ..Default::default() };
    Some(Speicher { gpu_gesamt, gpu_belegt: gpu_gesamt - gpu_frei, gpu_frei, ram_gesamt, ram_frei, zusage })
}

/// (gesamt, frei, was Windows noch zusagen kann)
fn ram() -> Option<(f64, f64, f64)> {
    unsafe {
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        let ok = GlobalMemoryStatusEx(&mut s) != 0;
        ok.then(|| (s.ullTotalPhys as f64 / MIB, s.ullAvailPhys as f64 / MIB, s.ullAvailPageFile as f64 / MIB))
    }
}

/// Um wie viel die Auslagerungsdateien noch wachsen koennen, und das Laufwerk, auf dem der Platz dafuer fehlt
fn auslagerung_waechst_um(ram_gesamt: f64) -> (f64, Option<char>) {
    let mut wachstum = 0.0;
    let mut voll = None;
    for (datei, hoechstens) in system::auslagerungsdateien().iter().filter_map(|e| auslagerungsdatei(e)) {
        let Some((gesamt, frei)) = datei.parent().and_then(system::laufwerk) else { continue };
        let grenze = hoechstens.unwrap_or_else(|| windows_grenze(ram_gesamt, gesamt as f64 / MIB));
        let fehlt = (grenze - von_datei(&datei)).max(0.0);
        // das letzte GB des Laufwerks laesst Windows frei
        let platz = (frei as f64 / MIB - 1024.0).max(0.0);
        if platz < fehlt {
            voll = datei.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
        }
        wachstum += fehlt.min(platz);
    }
    (wachstum, voll)
}

/// So gross darf eine Auslagerungsdatei werden, die Windows selbst verwaltet (nach Microsofts „Introduction to the page file“)
fn windows_grenze(ram_gesamt: f64, laufwerk: f64) -> f64 {
    (ram_gesamt * 3.0).max(4096.0).min(laufwerk / 8.0)
}

/// Pfad und Hoechstgroesse aus „c:\pagefile.sys 0 0“; None als Groesse, wenn Windows sie selbst bestimmt
fn auslagerungsdatei(eintrag: &str) -> Option<(PathBuf, Option<f64>)> {
    let mut teile = eintrag.split_whitespace();
    // „?:“ heisst: Windows waehlt auch das Laufwerk, und das ist seines
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let pfad = teile.next()?.replacen("?:", &system, 1);
    let hoechstens = teile.nth(1).and_then(|t| t.parse().ok()).filter(|mb| *mb > 0.0);
    Some((pfad.into(), hoechstens))
}

/// (gesamt, belegt, frei) der ersten Karte: ueber NVML, sonst nvidia-smi
fn gpu() -> Option<(f64, f64, f64)> {
    if let Some(m) = system::nvml().and_then(|n| n.device_by_index(0).ok()?.memory_info().ok()) {
        return Some((m.total as f64 / MIB, m.used as f64 / MIB, m.free as f64 / MIB));
    }
    let abfrage = ["--query-gpu=memory.total,memory.used,memory.free", "--format=csv,noheader,nounits"];
    let aus = system::befehl("nvidia-smi").args(abfrage).output().ok()?;
    let text = String::from_utf8_lossy(&aus.stdout);
    let mut werte = text.lines().next()?.split(',').map(|w| w.trim().parse().ok());
    Some((werte.next()??, werte.next()??, werte.next()??))
}

/// Arbeitsspeicher eines Prozesses (Working Set)
pub fn ram_von_prozess(pid: u32) -> f64 {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if h.is_null() {
            return 0.0;
        }
        let mut z: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        z.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = GetProcessMemoryInfo(h, &mut z, z.cb);
        CloseHandle(h);
        if ok == 0 { 0.0 } else { z.WorkingSetSize as f64 / MIB }
    }
}

/// Was Llama Control selbst reserviert hat, auch wenn es ausgelagert ist (im Task-Manager „Zugesicherte Größe“)
pub fn eigener() -> f64 {
    unsafe {
        let mut z: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        z.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut z).cast(), z.cb);
        if ok == 0 { 0.0 } else { z.PrivateUsage as f64 / MIB }
    }
}

/// Groesse einer Datei; 0, wenn es sie nicht gibt
pub fn von_datei(pfad: &Path) -> f64 {
    std::fs::metadata(pfad).map_or(0.0, |m| m.len() as f64 / MIB)
}

/// MiB als GB-Text mit Komma
pub fn gb(mib: f64) -> String {
    let mib = mib + 0.0; // macht aus -0.0 eine 0.0, sonst steht „-0,0“ da
    format!("{:.1}", mib / 1024.0).replace('.', ",")
}

/// Wie `gb`, ab 10 GB ohne Nachkommastelle: fuer Listen
pub fn gb_kurz(mib: f64) -> String {
    if mib < 10_240.0 { gb(mib) } else { format!("{:.0}", mib / 1024.0) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gb_ohne_negative_null() {
        assert_eq!(super::gb(-0.0), "0,0");
        assert_eq!(super::gb(1536.0), "1,5");
    }

    #[test]
    fn auslagerungsdatei_aus_der_registry() {
        let lesen = |e| super::auslagerungsdatei(e).unwrap();
        assert_eq!(lesen(r"d:\pagefile.sys 2048 8192"), (r"d:\pagefile.sys".into(), Some(8192.0)));
        assert_eq!(lesen(r"c:\pagefile.sys 0 0"), (r"c:\pagefile.sys".into(), None));
        let (pfad, grenze) = lesen(r"?:\pagefile.sys");
        assert!(pfad.is_absolute() && grenze.is_none(), "{pfad:?}");
        assert_eq!(super::auslagerungsdatei(" "), None);
        // 32 GB RAM: auf einem kleinen Laufwerk gilt ein Achtel davon, sonst das Dreifache des Arbeitsspeichers
        assert_eq!(super::windows_grenze(32_768.0, 400_000.0), 50_000.0);
        assert_eq!(super::windows_grenze(32_768.0, 4_000_000.0), 98_304.0);
    }

    #[test]
    fn modell_gibt_auch_zusagen_zurueck() {
        let s = super::Speicher { zusage: super::Zusage { frei: 500.0, ..Default::default() }, ..Default::default() };
        assert_eq!(s.ohne_modell(20_000.0, 1_000.0).zusage.frei, 21_500.0);
        assert_eq!(super::Speicher::default().ohne_modell(20_000.0, 0.0).zusage.frei, 0.0, "unbekannt bleibt unbekannt");
    }
}
