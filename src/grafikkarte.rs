//! Temperatur, Leistung und Auslastung der Grafikkarte, gelesen ueber den Treiber von NVIDIA.

use crate::system;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kurz_auch_ohne_leistung() {
        let k = Grafikkarte { grad: 61, watt: Some(286.6), ..Default::default() };
        assert_eq!(k.kurz(), "61 °C · 287 W");
        assert_eq!(Grafikkarte { watt: None, ..k }.kurz(), "61 °C");
    }
}
