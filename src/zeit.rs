//! Uhrzeit und Datum in Ortszeit, als Text.

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

fn ortszeit() -> SYSTEMTIME {
    unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    }
}

/// JJJJ-MM-TT HH:MM:SS
pub fn jetzt() -> String {
    let t = ortszeit();
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// TT.MM.JJJJ HH:MM
pub fn datum_uhrzeit() -> String {
    let t = ortszeit();
    format!("{:02}.{:02}.{} {:02}:{:02}", t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute)
}

/// TT.MM.JJJJ aus JJJJ-MM-TT
pub fn deutsch(datum: &str) -> String {
    datum.split('-').rev().collect::<Vec<_>>().join(".")
}

/// JJJJ-MM-TT
pub fn heute() -> String {
    let t = ortszeit();
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}

/// „8 Std. 5 Min.“ oder „12 Min.“
pub fn dauer(d: std::time::Duration) -> String {
    let minuten = d.as_secs() / 60;
    if minuten < 60 { format!("{minuten} Min.") } else { format!("{} Std. {} Min.", minuten / 60, minuten % 60) }
}

/// Sekunden seit 1970
pub fn unixzeit() -> std::time::Duration {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
}

/// Tage seit 1970 fuer JJJJ-MM-TT (fuer Altersvergleiche genuegt das)
pub fn tage_seit_1970(d: &str) -> i64 {
    let teile: Vec<i64> = d.split('-').filter_map(|t| t.parse().ok()).collect();
    if teile.len() < 3 {
        return 0;
    }
    let (mut j, m, t) = (teile[0], teile[1], teile[2]);
    let m2 = if m <= 2 {
        j -= 1;
        m + 9
    } else {
        m - 3
    };
    let era = j.div_euclid(400);
    let yoe = j - era * 400;
    let doy = (153 * m2 + 2) / 5 + t - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// JJJJ-MM-TT aus Tagen seit 1970 (Umkehrung von `tage_seit_1970`)
pub fn datum(tage: i64) -> String {
    let z = tage + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let m2 = (5 * doy + 2) / 153;
    let (t, m) = (doy - (153 * m2 + 2) / 5 + 1, if m2 < 10 { m2 + 3 } else { m2 - 9 });
    format!("{:04}-{m:02}-{t:02}", yoe + era * 400 + (m <= 2) as i64)
}

#[cfg(test)]
mod tests {
    use super::{datum, dauer, heute, jetzt, tage_seit_1970};
    use std::time::Duration;

    #[test]
    fn texte() {
        assert_eq!(dauer(Duration::from_secs(12 * 60 + 59)), "12 Min.");
        assert_eq!(dauer(Duration::from_secs(8 * 3600 + 300)), "8 Std. 5 Min.");
        assert_eq!(jetzt().len(), 19);
        assert!(jetzt().starts_with(&heute()));
    }

    #[test]
    fn tage() {
        assert_eq!(tage_seit_1970("1970-01-01"), 0);
        assert_eq!(tage_seit_1970("2024-03-01") - tage_seit_1970("2024-02-28"), 2);
        assert_eq!(tage_seit_1970("2026-12-15"), 20802);
        for tag in (0..40_000).step_by(17) {
            assert_eq!(tage_seit_1970(&datum(tag)), tag);
        }
        assert_eq!(datum(20_802), "2026-12-15");
    }
}
