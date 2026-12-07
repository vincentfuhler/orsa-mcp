//! Profile als TOML. Jede Sektion hat ein Pflichtfeld `source` (Herkunft der Werte).
//! Pixelgröße wird aus Panel-Auflösung und Bauraum **berechnet**, nicht eingetragen.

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
    /// Ausgabeformat: "goo" | "ctb" | "nanodlp"
    pub format: String,
    pub resolution_px: [u32; 2],
    /// Belichtbare Fläche X×Y und max. Bauhöhe Z in mm.
    pub build_volume_mm: [f32; 3],
    /// Optional zur Gegenprüfung: Herstellerangabe Pixelgröße in µm.
    #[serde(default)]
    pub pixel_size_um_claimed: Option<[f32; 2]>,
    #[serde(default)]
    pub tilting_vat: bool,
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
        if !["goo", "ctb", "nanodlp"].contains(&self.printer.format.as_str()) {
            bail!("Unbekanntes Format {}", self.printer.format);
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
    fn source_required() {
        let without = S4U.replacen("source =", "#source =", 1);
        assert!(Profile::from_toml(&without).is_err());
    }
}
