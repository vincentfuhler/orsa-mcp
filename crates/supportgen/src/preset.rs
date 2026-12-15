//! Voreinstellungen Fein / Normal / Schwer (Konzept Stützen v2, B5).
//!
//! Eine Quelle für Claude (`generate_supports` mit `preset`) und das Menüband in ORSA
//! („Stützen generieren“): gleiches Preset → gleiche [`SupportParams`] → gleiches `SupportSet`.
//! `Normal` ist genau [`SupportParams::default`]. Die Werte sind Startwerte (B5): weicher Bedarf
//! `critical/soft_angle_deg`, Mindest-Halt `min_hold_pct`, größte Spitze `tip_diameter_max_mm`,
//! Querstreben ab `brace_min_length_mm` (20/15/12 mm). Schlankheit `slenderness_max` einheitlich 25
//! (Grün-Grenze der Risikokarte; B5 nannte 35/30/25, siehe `SupportParams::default`).

use crate::SupportParams;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Kleine Narben, dünne Stützen, dichter – für feine, leichte Teile.
    Fine,
    /// Standard (= `SupportParams::default()`).
    #[default]
    Normal,
    /// Kräftige Spitzen und Schäfte, steilere Flächen gestützt – für große, schwere Teile.
    Heavy,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Fine, Preset::Normal, Preset::Heavy];

    /// Parameter des Presets (vollständig; einzelne Werte darf der Aufrufer danach ändern).
    pub fn params(self) -> SupportParams {
        let d = SupportParams::default();
        match self {
            Preset::Fine => SupportParams {
                tip_diameter_mm: 0.3,
                shaft_diameter_mm: 0.6,
                base_diameter_mm: 2.0,
                spacing_mm: 2.0,
                critical_angle_deg: 40.0,
                soft_angle_deg: 65.0,
                min_hold_pct: 1.0,
                tip_diameter_max_mm: 0.35,
                lift_mm: 4.0,
                brace_min_length_mm: 20.0,
                ..d
            },
            Preset::Normal => d,
            Preset::Heavy => SupportParams {
                tip_diameter_mm: 0.5,
                shaft_diameter_mm: 1.2,
                base_diameter_mm: 2.6,
                spacing_mm: 2.5,
                critical_angle_deg: 45.0,
                soft_angle_deg: 70.0,
                min_hold_pct: 2.5,
                tip_diameter_max_mm: 0.7,
                lift_mm: 6.0,
                brace_min_length_mm: 12.0,
                ..d
            },
        }
    }

    /// Anzeigename (Deutsch).
    pub fn label_de(self) -> &'static str {
        match self {
            Preset::Fine => "Fein",
            Preset::Normal => "Normal",
            Preset::Heavy => "Schwer",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_is_default_and_presets_differ() {
        let j = |p: &SupportParams| serde_json::to_value(p).unwrap();
        assert_eq!(j(&Preset::Normal.params()), j(&SupportParams::default()));
        assert_ne!(j(&Preset::Fine.params()), j(&Preset::Normal.params()));
        assert_ne!(j(&Preset::Heavy.params()), j(&Preset::Normal.params()));
        assert!(Preset::Fine.params().tip_diameter_mm < Preset::Heavy.params().tip_diameter_mm);
        assert_eq!(serde_json::to_value(Preset::Heavy).unwrap(), "heavy");
    }
}
