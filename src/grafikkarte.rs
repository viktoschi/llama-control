//! Temperatur, Leistung und Auslastung der Grafikkarte, gelesen ueber den Treiber von NVIDIA. Und was ein einzelnes Programm
//! von ihrem Speicher belegt, das weiss Windows.

use crate::speicher::MIB;
use crate::system;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Performance::*;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Grafikkarte {
    pub grad: u32,
    /// manche Notebooks verraten sie nicht
    pub watt: Option<f64>,
    /// Auslastung in Prozent
    pub last: u32,
    /// zu heiss: Der Treiber hat den Takt gesenkt
    pub gedrosselt: bool,
}

impl Grafikkarte {
    /// None ohne NVIDIA-Karte
    pub fn jetzt() -> Option<Grafikkarte> {
        #[cfg(debug_assertions)]
        if let Some(last) = std::env::var("LLAMA_TEST_LAST").ok().and_then(|prozent| prozent.parse().ok()) {
            return Some(Grafikkarte { last, ..Default::default() });
        }
        let karte = system::nvml()?.device_by_index(0).ok()?;
        let zu_heiss = ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN;
        Some(Grafikkarte {
            grad: karte.temperature(TemperatureSensor::Gpu).ok()?,
            watt: karte.power_usage().ok().map(|milliwatt| milliwatt as f64 / 1000.0),
            last: karte.utilization_rates().map_or(0, |a| a.gpu),
            gedrosselt: karte.current_throttle_reasons().is_ok_and(|gruende| gruende.intersects(zu_heiss)),
        })
    }

    /// „61 °C · 287 W“
    pub fn kurz(&self) -> String {
        let watt = self.watt.map_or(String::new(), |w| format!(" · {w:.0} W"));
        format!("{} °C{watt}", self.grad)
    }
}

/// Zeigt, wie viel Grafikspeicher ein Programm belegt. Der Treiber verschweigt das unter Windows, die Leistungsindikatoren
/// von Windows nennen es. Die erste Anzeige braucht eine halbe Sekunde, danach kostet Nachsehen fast nichts.
pub struct Speicheranzeige {
    abfrage: PDH_HQUERY,
    zaehler: PDH_HCOUNTER,
}

impl Speicheranzeige {
    pub fn fuer(pid: u32) -> Speicheranzeige {
        let mut neu = Speicheranzeige { abfrage: null_mut(), zaehler: null_mut() };
        let pfad = system::breit(&format!(r"\GPU Process Memory(pid_{pid}_*)\Dedicated Usage"));
        unsafe {
            PdhOpenQueryW(null(), 0, &mut neu.abfrage);
            PdhAddEnglishCounterW(neu.abfrage, pfad.as_ptr(), 0, &mut neu.zaehler);
        }
        neu
    }

    /// MiB auf allen Grafikkarten zusammen; 0, wenn das Programm nichts belegt oder Windows es nicht verraet
    pub fn mib(&self) -> f64 {
        let (mut bytes, mut anzahl) = (0, 0);
        unsafe {
            if PdhCollectQueryData(self.abfrage) != 0
                || PdhGetFormattedCounterArrayW(self.zaehler, PDH_FMT_LARGE, &mut bytes, &mut anzahl, null_mut()) != PDH_MORE_DATA
            {
                return 0.0;
            }
            // u64 wegen der Ausrichtung; hinter den Werten stehen im selben Puffer ihre Namen
            let mut puffer = vec![0u64; (bytes as usize).div_ceil(8)];
            let werte = puffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(self.zaehler, PDH_FMT_LARGE, &mut bytes, &mut anzahl, werte) != 0 {
                return 0.0;
            }
            let werte = std::slice::from_raw_parts(werte, anzahl as usize);
            werte.iter().map(|w| w.FmtValue.Anonymous.largeValue as f64 / MIB).sum()
        }
    }
}

impl Drop for Speicheranzeige {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.abfrage) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speicheranzeige_ohne_grafikspeicher() {
        assert_eq!(Speicheranzeige::fuer(u32::MAX).mib(), 0.0, "das Programm gibt es nicht");
        assert!(Speicheranzeige::fuer(std::process::id()).mib() >= 0.0);
    }

    #[test]
    fn kurz_auch_ohne_leistung() {
        let k = Grafikkarte { grad: 61, watt: Some(286.6), ..Default::default() };
        assert_eq!(k.kurz(), "61 °C · 287 W");
        assert_eq!(Grafikkarte { watt: None, ..k }.kurz(), "61 °C");
    }
}
