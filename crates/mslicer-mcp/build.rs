//! ORSA: Windows-Versionsressource der `orsa-mcp.exe` (Produktname „ORSA“, Version = ORSA-Release)
//! für die Code-Signatur. Die CI setzt `ORSA_VERSION` aus der Release-Eingabe; ohne sie gilt
//! [`FALLBACK_VERSION`] (die Version des ORSA-Releases, zu dem dieser Stand gehört).

/// Gleiche Nummer wie `mslicer/orsa-version.txt` im ORSA-Repository.
const FALLBACK_VERSION: &str = "0.2.0";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=ORSA_VERSION");
    let version = match std::env::var("ORSA_VERSION") {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_start_matches('v').to_owned(),
        _ => FALLBACK_VERSION.to_owned(),
    };
    assert!(
        version_parts(&version).is_some(),
        "ORSA_VERSION must look like 1.2.3, got {version:?}"
    );

    // Build-Skripte laufen auf dem Host: `cfg(target_os)` ist das des Hosts. winres (rc.exe) gibt
    // es nur auf Windows-Hosts; eingebettet wird nur, wenn auch das Ziel Windows ist.
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_resources(&version);
    }
}

/// `x.y.z` → [x, y, z] (je höchstens 65535, wie es die Windows-Versionsressource verlangt).
fn version_parts(version: &str) -> Option<[u16; 3]> {
    let mut parts = version.split('.').map(|p| p.parse::<u16>().ok());
    let out = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(out)
}

#[cfg(target_os = "windows")]
fn windows_resources(version: &str) {
    let [major, minor, patch] = version_parts(version).unwrap();
    let numeric = (major as u64) << 48 | (minor as u64) << 32 | (patch as u64) << 16;
    let mut res = winres::WindowsResource::new();
    res.set("ProductName", "ORSA")
        .set("FileDescription", "ORSA assistant tools (MCP server)")
        .set("CompanyName", "ORSA contributors")
        .set(
            "LegalCopyright",
            "GPL-3.0. ORSA contributors; uses mslicer by Connor Slade and contributors",
        )
        .set("OriginalFilename", "orsa-mcp.exe")
        .set("InternalName", "orsa-mcp")
        .set("ProductVersion", version)
        .set("FileVersion", version)
        .set_version_info(winres::VersionInfo::PRODUCTVERSION, numeric)
        .set_version_info(winres::VersionInfo::FILEVERSION, numeric);
    res.compile().unwrap();
}
