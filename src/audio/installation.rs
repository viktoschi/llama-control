//! audio.cpp installieren und aktualisieren: installierte Version, neuestes Release auf GitHub passend zur Grafikkarte.

use super::dienst;
use crate::konfig::audio_ordner;
use crate::pakete::{self, Paket, Release};
use crate::system;
use crate::vorgang::{Ergebnis, Vorgang};
use std::path::PathBuf;

const PROJEKT: &str = "0xShug0/audio.cpp";
const SERVER: &str = "audiocpp_server.exe";

/// Ein Release mit den Paketen, die dieser PC braucht
#[derive(Debug, Clone, Default)]
pub struct Fassung {
    pub version: String,
    pub datum: String,
    pub seite: String,
    /// CUDA-Laufzeit (nur wenn sie im Ordner fehlt), dann audio.cpp selbst
    pub pakete: Vec<Paket>,
    /// „CUDA 13.3“ oder „Vulkan“
    pub variante: String,
}

impl Fassung {
    /// None bei Vorabversionen (v0.9.10-preview) und wenn nichts Passendes dabei ist
    fn aus(r: Release) -> Option<Fassung> {
        let version = r.tag.strip_prefix('v').filter(|v| !v.contains('-'))?.to_string();
        let (pakete, variante) = pakete_waehlen(&r, &version, system::cuda_version(), pakete::cuda_laufzeit(&audio_ordner()))?;
        Some(Fassung { version, datum: r.datum, seite: r.seite, pakete, variante })
    }

    pub fn groesse_mb(&self) -> u64 {
        self.pakete.iter().map(|p| p.groesse).sum::<u64>() / 1_048_576
    }
}

/// audiocpp_server.exe, wenn es installiert ist
pub fn server_finden() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if crate::attrappe::aktiv() {
        return std::env::current_exe().ok();
    }
    Some(audio_ordner().join(SERVER)).filter(|p| p.exists())
}

pub fn eingerichtet() -> bool {
    server_finden().is_some()
}

/// Version der installierten Fassung; None, wenn es keine gibt oder sie nicht startet. Dauert einen Moment.
pub fn version_installiert() -> Option<String> {
    let aus = system::befehl(server_finden()?).arg("--version").output().ok()?;
    let text = [aus.stdout, aus.stderr].concat();
    let re = regex::Regex::new(r"audio\.cpp v?(\d+(?:\.\d+)+)").ok()?;
    re.captures(&String::from_utf8_lossy(&text)).map(|c| c[1].to_string())
}

/// Neuestes fertiges Release, das fuer diesen PC ein Paket hat
pub fn neueste_fassung() -> Result<Fassung, String> {
    // „latest“ zeigt bei diesem Projekt auch auf Vorabversionen
    let liste = pakete::github(PROJEKT, "releases?per_page=10").map_err(|e| format!("GitHub nicht erreichbar: {e}"))?;
    let passend = liste.as_array().into_iter().flatten().find_map(|r| Fassung::aus(Release::lesen(r)));
    passend.ok_or("Für diesen PC gibt es kein passendes Paket.".into())
}

/// CUDA in der hoechsten Fassung, die der Treiber kann, sonst Vulkan
fn pakete_waehlen(r: &Release, version: &str, treiber: Option<u32>, laufzeit: Option<u32>) -> Option<(Vec<Paket>, String)> {
    let paket = |teil: &str| r.paket(&format!("audio-v{version}-{teil}.zip")).cloned();
    let muster = format!(r"^audio-v{}-bin-windows-x64-cuda(\d+)\.(\d+)\.zip$", regex::escape(version));
    let Some((haupt, neben)) = pakete::cuda_fassung(r, &muster, treiber, laufzeit) else {
        return Some((vec![paket("bin-windows-x64-vulkan")?], "Vulkan".into()));
    };
    let mut pakete = vec![paket(&format!("bin-windows-x64-cuda{haupt}.{neben}"))?];
    if laufzeit != Some(haupt) {
        pakete.insert(0, paket(&format!("cudart-windows-x64-cuda{haupt}.{neben}"))?);
    }
    Some((pakete, format!("CUDA {haupt}.{neben}")))
}

/// Erstinstallation oder Update; ein laufendes audio.cpp wird vorher beendet und startet mit der naechsten Anfrage wieder
pub fn installieren(f: &Fassung, v: &Vorgang) -> Ergebnis {
    let dateien = pakete::alle_holen(&f.pakete, v)?;
    v.schritt(format!("audio.cpp {} wird installiert …", f.version));
    dienst::beenden();
    pakete::einspielen(&dateien, &audio_ordner(), SERVER).map_err(|e| format!("Installation fehlgeschlagen: {e}"))?;
    if version_installiert().is_none() {
        return Err("audio.cpp ist entpackt, startet aber nicht. Meist ist der Grafiktreiber zu alt.".into());
    }
    Ok(format!("audio.cpp {} ist installiert.", f.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passende_pakete() {
        let namen = [
            "audio-v1.2.3-bin-windows-x64-cuda12.4.zip",
            "audio-v1.2.3-bin-windows-x64-cuda13.3.zip",
            "audio-v1.2.3-bin-windows-x64-vulkan-portable.zip",
            "audio-v1.2.3-bin-windows-x64-vulkan.zip",
            "audio-v1.2.3-cudart-windows-x64-cuda12.4.zip",
            "audio-v1.2.3-cudart-windows-x64-cuda13.3.zip",
            "audio-v1.2.3-lib-windows-x64-cuda13.3.zip",
        ];
        let r = Release { pakete: namen.map(|n| Paket { name: n.into(), ..Default::default() }).into(), ..Default::default() };
        let waehlen = |treiber, laufzeit| {
            let (p, variante) = pakete_waehlen(&r, "1.2.3", treiber, laufzeit).unwrap();
            (p.into_iter().map(|p| p.name).collect::<Vec<_>>(), variante)
        };
        assert_eq!(waehlen(Some(13), None), (vec![namen[5].into(), namen[1].into()], "CUDA 13.3".into()));
        assert_eq!(waehlen(Some(13), Some(13)).0, [namen[1]], "die Laufzeit ist schon da");
        assert_eq!(waehlen(Some(12), None).0, [namen[4], namen[0]]);
        assert_eq!(waehlen(None, None), (vec![namen[3].into()], "Vulkan".into()));
        let vorab = Release { tag: "v1.2.4-preview".into(), ..r.clone() };
        assert!(Fassung::aus(vorab).is_none(), "Vorabversionen bleiben aussen vor");
    }
}
