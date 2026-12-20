//! Profile als TOML. Jede Sektion hat ein Pflichtfeld `source` (Herkunft der Werte).
//! Pixelgröße wird aus Panel-Auflösung und Bauraum **berechnet**, nicht eingetragen.

pub mod elegoo;

use anyhow::{Context, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub printer: Printer,
    pub exposure: Exposure,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Printer {
    pub name: String,
    /// Herkunft der Druckerdaten (Pflicht).
    pub source: String,
    /// Ausgabeformat (Schlüssel wie in ORSAs Druckerliste): "goo" | "ctb" (v5, verschlüsselt) |
    /// "ctb-legacy" (v4) | "nanodlp"
    pub format: String,
    pub resolution_px: [u32; 2],
    /// Belichtbare Fläche X×Y und max. Bauhöhe Z in mm.
    pub build_volume_mm: [f32; 3],
    /// Optional zur Gegenprüfung: Herstellerangabe Pixelgröße in µm.
    #[serde(default)]
    pub pixel_size_um_claimed: Option<[f32; 2]>,
    #[serde(default)]
    pub tilting_vat: bool,
    /// .goo: `per_layer_settings` im Dateikopf (Standard `true` wie mslicer). Die Firmware des
    /// Saturn 4 Ultra 16K (V1.5.7) ändert bei `true` die Z-Höhe nie – dort `false` (wie ELEGOO
    /// SatelLite; Quelle in ORSA: `goo_per_layer` in assets/printers.toml).
    #[serde(default = "d_true")]
    pub goo_per_layer_settings: bool,
    /// .goo: `printer_name`/`printer_type` im Dateikopf („ELEGOO Saturn 4 Ultra 16K“, höchstens
    /// 32 Byte); ohne Angabe der mslicer-Standard.
    #[serde(default)]
    pub goo_printer_name: Option<String>,
}

fn d_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Exposure {
    /// Herkunft der Belichtungswerte (Pflicht). Resin-abhängig → kalibrieren!
    pub source: String,
    pub layer_height_mm: f32,
    pub bottom_layers: u32,
    pub transition_layers: u32,
    pub exposure_s: f32,
    pub bottom_exposure_s: f32,
    #[serde(default = "d_delay")]
    pub exposure_delay_s: f32,
    #[serde(default = "d_pwm")]
    pub pwm_percent: f32,
    pub lift_distance_mm: f32,
    pub lift_speed_mm_min: f32,
    pub retract_speed_mm_min: f32,
    pub bottom_lift_distance_mm: f32,
    pub bottom_lift_speed_mm_min: f32,
    pub bottom_retract_speed_mm_min: f32,
}
fn d_delay() -> f32 {
    1.0
}
fn d_pwm() -> f32 {
    100.0
}

impl Printer {
    /// Pixelgröße in mm, berechnet aus Bauraum / Auflösung.
    pub fn pixel_size_mm(&self) -> [f32; 2] {
        [
            self.build_volume_mm[0] / self.resolution_px[0] as f32,
            self.build_volume_mm[1] / self.resolution_px[1] as f32,
        ]
    }
}

impl Profile {
    pub fn from_toml(s: &str) -> Result<Self> {
        let p: Profile = toml::from_str(s).context("Profil-TOML ungültig")?;
        p.validate()?;
        Ok(p)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let s = std::fs::read_to_string(path)
            .with_context(|| format!("Profil lesen: {}", path.display()))?;
        Self::from_toml(&s)
    }

    pub fn validate(&self) -> Result<()> {
        if self.printer.source.trim().is_empty() || self.exposure.source.trim().is_empty() {
            bail!("`source` darf nicht leer sein");
        }
        if !FORMATS.contains(&self.printer.format.as_str()) {
            bail!("Unbekanntes Format „{}“ (unterstützt: {})", self.printer.format, FORMATS.join(", "));
        }
        if let Some(c) = self.printer.pixel_size_um_claimed {
            let p = self.printer.pixel_size_mm();
            for k in 0..2 {
                let calc = p[k] * 1000.0;
                if (calc - c[k]).abs() > 0.5 {
                    bail!(
                        "Pixelgröße {}: berechnet {calc:.2} µm ≠ angegeben {} µm",
                        ["X", "Y"][k],
                        c[k]
                    );
                }
            }
        }
        let e = &self.exposure;
        if !(0.01..=0.3).contains(&e.layer_height_mm) {
            bail!("Schichthöhe {} mm unplausibel", e.layer_height_mm);
        }
        Ok(())
    }
}

/// Ausgabeformate, die der Slicer schreiben kann (Schlüssel wie in ORSAs Druckerliste).
pub const FORMATS: [&str; 4] = ["goo", "ctb", "ctb-legacy", "nanodlp"];

/// Format, wenn ORSA keins meldet (ältere Versionen ohne Druckerwahl): wie bisher .goo.
pub const FALLBACK_FORMAT: &str = "goo";

/// Dateiendung zu einem Format-Schlüssel (`ctb-legacy` → `ctb`).
pub fn format_extension(format: &str) -> &str {
    match format {
        "ctb-legacy" => "ctb",
        f => f,
    }
}

// ------------------------------------------------------------------ gemeinsame Harzprofile

/// Harzprofil im Format der ORSA-GUI (`<ORSA-config>/resins/*.toml`).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Resin {
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub calibrated: bool,
    pub density_g_ml: f32,
    #[serde(default)]
    pub price_per_l: f32,
    pub layer_height_mm: f32,
    pub bottom_layers: u32,
    pub transition_layers: u32,
    pub exposure_s: f32,
    pub bottom_exposure_s: f32,
    pub exposure_delay_s: f32,
    pub pwm_percent: f32,
    pub lift_distance_mm: f32,
    pub lift_speed_mm_min: f32,
    pub retract_speed_mm_min: f32,
    pub bottom_lift_distance_mm: f32,
    pub bottom_lift_speed_mm_min: f32,
    pub bottom_retract_speed_mm_min: f32,
}

/// Aktuelle Auswahl, die die ORSA-GUI nach `<ORSA-config>/mslicer-ai/current.toml` schreibt.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Current {
    pub printer_name: String,
    pub resolution_px: [u32; 2],
    pub build_volume_mm: [f32; 3],
    pub resin: Option<String>,
    #[serde(default)]
    pub modified: bool,
    /// Drucker vom Nutzer bewusst gewählt bzw. bestätigt (`None`: ältere ORSA-Version ohne
    /// Druckerwahl).
    #[serde(default)]
    pub printer_confirmed: Option<bool>,
    /// Format, das der Drucker annimmt (ORSA meldet die Dateiendung: `goo`, `ctb`, `nanodlp`).
    #[serde(default)]
    pub output_format: Option<String>,
    /// Oberflächensprache von ORSA (`"de"` bzw. `"en"`); `None`: ältere ORSA – dann Deutsch.
    #[serde(default)]
    pub ui_language: Option<String>,
    /// .goo-Kopf für den gewählten Drucker (siehe [`Printer::goo_per_layer_settings`]); fehlt
    /// (ältere ORSA): `true`.
    #[serde(default)]
    pub goo_per_layer_settings: Option<bool>,
    /// .goo-Kopf: Druckername (siehe [`Printer::goo_printer_name`]).
    #[serde(default)]
    pub goo_printer_name: Option<String>,
}

impl Current {
    /// `<ORSA-config>/mslicer-ai/current.toml` lesen.
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join("mslicer-ai").join("current.toml");
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("Keine Auswahl aus ORSA gefunden ({})", path.display()))?;
        toml::from_str(&text).context("current.toml ungültig")
    }

    /// Ausgabeformat des gewählten Druckers als Schlüssel aus [`FORMATS`]; fehlt es oder ist es
    /// leer: [`FALLBACK_FORMAT`]. Nicht unterstützte Formate sind ein Fehler (nie still .goo).
    pub fn format(&self) -> Result<String> {
        let raw = self.output_format.as_deref().map(str::trim).unwrap_or_default();
        let f = raw.trim_start_matches('.').to_ascii_lowercase();
        if f.is_empty() {
            return Ok(FALLBACK_FORMAT.into());
        }
        // ORSA meldet nur die Dateiendung – bei .ctb fehlt die Version (v4 bzw. v5); raten wäre
        // eine Datei, die der Drucker womöglich ablehnt.
        if f == "ctb" {
            bail!(
                "Drucker „{}“ in ORSA verlangt .ctb, ORSA meldet aber nicht, ob v4 oder v5 – \
                 orsa-mcp kann dafür noch nicht slicen; bitte in ORSA selbst slicen",
                self.printer_name
            );
        }
        if !FORMATS.contains(&f.as_str()) {
            bail!(
                "Drucker „{}“ in ORSA verlangt das Format .{f} – das kann orsa-mcp nicht schreiben (unterstützt: {})",
                self.printer_name,
                FORMATS.join(", ")
            );
        }
        Ok(f)
    }
}

/// Name des Konfigurationsordners der ORSA-GUI unter dem Systemordner (macOS:
/// `~/Library/Application Support/ORSA`, Windows: `%APPDATA%\ORSA`, Linux: `~/.config/ORSA`).
pub const CONFIG_DIR_NAME: &str = "ORSA";
/// Früherer Ordner (mslicer); gilt, solange ORSA noch nicht gestartet wurde.
pub const LEGACY_CONFIG_DIR_NAME: &str = "mslicer";

/// Konfigurationsordner der ORSA-GUI (Harzprofile `resins/`, Auswahl `mslicer-ai/current.toml`):
/// `ORSA_CONFIG_DIR` bzw. `MSLICER_CONFIG_DIR`, sonst Systemordner (wie die App: `ORSA_CONFIG_HOME`
/// oder `dirs::config_dir()`) + `ORSA`; gibt es den noch nicht, aber den früheren Ordner von
/// mslicer, dann diesen.
pub fn config_dir() -> Option<std::path::PathBuf> {
    let env = ["ORSA_CONFIG_DIR", "MSLICER_CONFIG_DIR"]
        .iter()
        .find_map(|v| std::env::var_os(v).filter(|d| !d.is_empty()))
        .map(std::path::PathBuf::from);
    let base = || {
        std::env::var_os("ORSA_CONFIG_HOME")
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(dirs::config_dir)
    };
    env.or_else(|| Some(config_dir_in(&base()?)))
}

/// Wie [`config_dir`] ohne Umgebungsvariablen, unter `base`.
pub fn config_dir_in(base: &Path) -> std::path::PathBuf {
    let dir = base.join(CONFIG_DIR_NAME);
    let legacy = base.join(LEGACY_CONFIG_DIR_NAME);
    if !dir.is_dir() && legacy.is_dir() { legacy } else { dir }
}

impl Resin {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let s = std::fs::read_to_string(path).with_context(|| format!("Harzprofil lesen: {}", path.display()))?;
        toml::from_str(&s).with_context(|| format!("Harzprofil ungültig: {}", path.display()))
    }

    pub fn exposure(&self) -> Exposure {
        let cal = if self.calibrated { "kalibriert" } else { "unkalibriert" };
        Exposure {
            source: format!("Harzprofil „{}“ ({cal}): {}", self.name, self.source),
            layer_height_mm: self.layer_height_mm,
            bottom_layers: self.bottom_layers,
            transition_layers: self.transition_layers,
            exposure_s: self.exposure_s,
            bottom_exposure_s: self.bottom_exposure_s,
            exposure_delay_s: self.exposure_delay_s,
            pwm_percent: self.pwm_percent,
            lift_distance_mm: self.lift_distance_mm,
            lift_speed_mm_min: self.lift_speed_mm_min,
            retract_speed_mm_min: self.retract_speed_mm_min,
            bottom_lift_distance_mm: self.bottom_lift_distance_mm,
            bottom_lift_speed_mm_min: self.bottom_lift_speed_mm_min,
            bottom_retract_speed_mm_min: self.bottom_retract_speed_mm_min,
        }
    }
}

/// Profil aus der aktuellen ORSA-Auswahl (Drucker + Harzprofil). Liefert zusätzlich Hinweise.
pub fn from_mslicer_selection(config_dir: &Path) -> Result<(Profile, Vec<String>)> {
    from_current(config_dir, &Current::load(config_dir)?)
}

/// Wie [`from_mslicer_selection`] mit bereits gelesener Auswahl.
pub fn from_current(config_dir: &Path, cur: &Current) -> Result<(Profile, Vec<String>)> {
    let format = cur.format()?;
    let stem = cur.resin.clone().context("In ORSA ist kein Harzprofil gewählt")?;
    let resin = Resin::load(config_dir.join("resins").join(format!("{stem}.toml")))?;
    let mut notes = Vec::new();
    if !resin.calibrated {
        notes.push(format!("Harzprofil „{}“ ist nicht kalibriert", resin.name));
    }
    if cur.modified {
        notes.push("In ORSA weichen die Projektwerte vom Harzprofil ab – gesliced wird mit dem gespeicherten Profil".into());
    }
    let profile = Profile {
        printer: Printer {
            name: cur.printer_name.clone(),
            source: "Auswahl in ORSA (current.toml)".into(),
            format,
            resolution_px: cur.resolution_px,
            build_volume_mm: cur.build_volume_mm,
            pixel_size_um_claimed: None,
            tilting_vat: false,
            goo_per_layer_settings: cur.goo_per_layer_settings.unwrap_or(true),
            goo_printer_name: cur.goo_printer_name.clone().filter(|n| !n.trim().is_empty()),
        },
        exposure: resin.exposure(),
    };
    profile.validate()?;
    Ok((profile, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const S4U: &str = include_str!("../../../profiles/elegoo-saturn-4-ultra-16k.toml");

    #[test]
    fn saturn4u16k_pixel_size() {
        let p = Profile::from_toml(S4U).unwrap();
        let px = p.printer.pixel_size_mm();
        assert!((px[0] * 1000.0 - 14.0).abs() < 0.01, "{px:?}");
        assert!((px[1] * 1000.0 - 19.0).abs() < 0.01, "{px:?}");
    }

    #[test]
    fn config_dir_prefers_orsa_then_mslicer() {
        let base = std::env::temp_dir().join(format!("orsa-profile-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        assert_eq!(config_dir_in(&base), base.join("ORSA"));
        std::fs::create_dir_all(base.join("mslicer")).unwrap();
        assert_eq!(config_dir_in(&base), base.join("mslicer"));
        std::fs::create_dir_all(base.join("ORSA")).unwrap();
        assert_eq!(config_dir_in(&base), base.join("ORSA"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn selection_from_mslicer_dir() {
        let dir = std::env::temp_dir().join("profile_sel_test");
        std::fs::create_dir_all(dir.join("resins")).unwrap();
        std::fs::create_dir_all(dir.join("mslicer-ai")).unwrap();
        std::fs::write(dir.join("resins/test.toml"), include_str!("../../../profiles/resin-placeholder.toml")).unwrap();
        std::fs::write(
            dir.join("mslicer-ai/current.toml"),
            "printer_name = \"Elegoo Saturn 4 Ultra 16K\"\nresolution_px = [15120, 6230]\nbuild_volume_mm = [211.68, 118.37, 220.0]\nresin = \"test\"\nmodified = true\n",
        )
        .unwrap();
        let (p, notes) = from_mslicer_selection(&dir).unwrap();
        assert_eq!(p.printer.resolution_px, [15120, 6230]);
        assert!((p.exposure.exposure_s - 2.5).abs() < 1e-6);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(p.printer.format, "goo", "ohne output_format: .goo");
        // ältere ORSA ohne .goo-Kopfangaben: mslicer-Standard
        assert!(p.printer.goo_per_layer_settings && p.printer.goo_printer_name.is_none());

        // ORSA meldet den .goo-Kopf des gewählten Druckers (Saturn 4 Ultra 16K)
        let mut cur = Current::load(&dir).unwrap();
        cur.goo_per_layer_settings = Some(false);
        cur.goo_printer_name = Some("ELEGOO Saturn 4 Ultra 16K".into());
        let (p, _) = from_current(&dir, &cur).unwrap();
        assert!(!p.printer.goo_per_layer_settings);
        assert_eq!(p.printer.goo_printer_name.as_deref(), Some("ELEGOO Saturn 4 Ultra 16K"));
    }

    /// .goo-Kopf: Saturn-Profil schreibt `per_layer_settings = false`; Profile ohne Angabe `true`.
    #[test]
    fn goo_header_fields() {
        let p = Profile::from_toml(S4U).unwrap();
        assert!(!p.printer.goo_per_layer_settings);
        assert_eq!(p.printer.goo_printer_name.as_deref(), Some("ELEGOO Saturn 4 Ultra 16K"));
        let plain = S4U.replace("goo_per_layer_settings = false\n", "").replace("goo_printer_name = \"ELEGOO Saturn 4 Ultra 16K\"\n", "");
        assert_ne!(plain, S4U);
        let p = Profile::from_toml(&plain).unwrap();
        assert!(p.printer.goo_per_layer_settings && p.printer.goo_printer_name.is_none());
    }

    /// `output_format` aus current.toml: übernommen; fehlt/leer → goo; nicht unterstützt bzw.
    /// mehrdeutig (.ctb ohne Version) → klarer Fehler statt stillem .goo.
    #[test]
    fn output_format_from_current() {
        let base = "printer_name = \"P\"\nresolution_px = [100, 100]\nbuild_volume_mm = [10.0, 10.0, 10.0]\n";
        let cur = |extra: &str| toml::from_str::<Current>(&format!("{base}{extra}")).unwrap();
        let c = cur("");
        assert_eq!((c.format().unwrap().as_str(), c.printer_confirmed), ("goo", None));
        assert_eq!(cur("output_format = \"\"\n").format().unwrap(), "goo");
        assert_eq!(cur("output_format = \"nanodlp\"\n").format().unwrap(), "nanodlp");
        assert_eq!(cur("output_format = \".GOO\"\n").format().unwrap(), "goo");
        assert_eq!(cur("output_format = \"ctb-legacy\"\n").format().unwrap(), "ctb-legacy");
        let e = cur("output_format = \"svg\"\n").format().unwrap_err().to_string();
        assert!(e.contains(".svg") && e.contains("unterstützt"), "{e}");
        let e = cur("output_format = \"ctb\"\n").format().unwrap_err().to_string();
        assert!(e.contains("v4 oder v5"), "{e}");
        let c = cur("printer_confirmed = false\noutput_format = \"goo\"\n");
        assert_eq!(c.printer_confirmed, Some(false));
        assert_eq!(format_extension("ctb-legacy"), "ctb");
    }

    #[test]
    fn source_required() {
        let without = S4U.replacen("source =", "#source =", 1);
        assert!(Profile::from_toml(&without).is_err());
    }
}
