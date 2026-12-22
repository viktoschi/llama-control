use std::process::Command;

fn main() {
    println!("cargo:rustc-env=LLAMA_CONTROL_VERSION={}", version());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("llama_control.ico");
        res.set("FileDescription", "Llama Control – Steuerung fuer llama.cpp");
        res.set("ProductName", "Llama Control");
        if let Err(e) = res.compile() {
            println!("cargo:warning=Icon nicht eingebettet: {e}");
        }
    }
}

/// Welche Version dieser Stand ist. Beim Release schreibt CI die Nummer in Cargo.toml. Selbst gebaut steht dort nur
/// die Grundnummer X.Y.0, dann sagen es die Git-Tags: die Nummer des letzten Releases, mit eigenen Aenderungen die
/// naechste (unter der CI diesen Stand beim Push veroeffentlicht). Leer, wenn es sich nicht feststellen laesst.
fn version() -> String {
    let paket = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    if std::env::var_os("GITHUB_ACTIONS").is_some() || !paket.ends_with(".0") {
        return paket;
    }
    aus_git(&paket).unwrap_or_default()
}

fn aus_git(paket: &str) -> Option<String> {
    let reihe = paket.strip_suffix(".0")?;
    let muster = format!("v{reihe}.*");
    let aus = Command::new("git").args(["describe", "--tags", "--long", "--dirty", "--match", &muster]).output().ok()?;
    if !aus.status.success() {
        return None;
    }
    // v0.1.26-0-g7f38280-dirty
    let text = String::from_utf8(aus.stdout).ok()?;
    let mut teile = text.trim().split('-');
    let nummer: u32 = teile.next()?.rsplit_once('.')?.1.parse().ok()?;
    let voraus = teile.next()? != "0" || text.trim().ends_with("-dirty");
    Some(format!("{reihe}.{}", nummer + u32::from(voraus)))
}
