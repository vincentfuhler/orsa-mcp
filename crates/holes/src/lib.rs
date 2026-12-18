//! Ablauf- und Belüftungslöcher: Vorschläge zur aktuellen Lage ([`suggest_holes`]) und Bohren
//! per Mesh-Boolean ([`drill`], Differenz mit Zylindern über Manifold).
//!
//! Löcher gehören zum Modell (Modellrahmen = Koordinaten des Netzes, wie geladen) als
//! Parameterliste ([`Hole`]); das gebohrte Netz wird aus Original plus Löchern abgeleitet, damit
//! sich Löcher wieder entfernen lassen. Vorschläge stehen im Analyse-Rahmen (rotiertes Modell,
//! XY-Mitte der Hülle = 0, tiefster Punkt z = 0) – [`Frame`] rechnet um. Ein Loch an frei
//! gewähltem Ort prüft und baut [`HoleProbe`] (Werkzeug „Loch setzen“).

mod drill;
pub(crate) mod effects;
mod probe;
mod ray;
mod suggest;

pub use drill::{drill, drill_mapped, NEW_FACE};
pub use effects::{ZoneEffect, pocket_name, preview_effects, preview_effects_in, zone_effects, zone_effects_in};
pub use probe::{HoleProbe, HoleReject, HoleSpot, hole_at};
pub use suggest::{DEFAULT_DIAMETER_MM, HoleSuggestion, HoleZone, suggest_holes};

use meshkit::{Mesh, V3};
use nalgebra::Rotation3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Zweck eines Lochs.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HolePurpose {
    /// Ablauf: Harz läuft beim Heben ab (in Drucklage tiefste Stelle der Mulde)
    Drain,
    /// Belüftung: Luft strömt nach (plattennächste Stelle, gegen Saugnapf und Unterdruck)
    Vent,
}

impl HolePurpose {
    pub fn label_de(self) -> &'static str {
        match self {
            HolePurpose::Drain => "Ablauf",
            HolePurpose::Vent => "Belüftung",
        }
    }
}

/// Über die Öffnung hinaus nach außen verlängert (mm), damit der Zylinder die Außenfläche sicher
/// durchstößt – auch bei gewölbter oder schräger Fläche.
pub const OVERSHOOT_MM: f32 = 1.0;

/// Kleinster Durchmesser (mm), durch den Harz abläuft bzw. Luft nachströmt. Dünnere Löcher
/// setzen sich zu (Oberflächenspannung, Bedienkonzept L1: Ø 1,5–8 mm): Vorher/Nachher wertet
/// eine Mulde, in die nur solche Löcher münden, als nicht behoben („Loch zu klein?“).
pub const MIN_DRAIN_DIAMETER_MM: f32 = 1.5;

/// Zulässiger Durchmesser (mm) und Tiefe (mm) eines Lochs.
pub const DIAMETER_RANGE: std::ops::RangeInclusive<f32> = 0.5..=8.0;
pub const DEPTH_RANGE: std::ops::RangeInclusive<f32> = 0.2..=40.0;

/// Ein Loch am Modell (Modellrahmen, mm).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Hole {
    pub id: u32,
    /// Mitte der Öffnung an der Außenfläche
    pub at_mm: [f32; 3],
    /// Bohrrichtung (Einheitsvektor) von der Öffnung in das Modell hinein
    pub dir: [f32; 3],
    pub diameter_mm: f32,
    /// Bohrtiefe ab `at_mm` entlang `dir` (durch die Wand bis in die Mulde)
    pub depth_mm: f32,
    pub purpose: HolePurpose,
}

impl Hole {
    /// Prüft Maße und Richtung.
    pub fn validate(&self) -> anyhow::Result<()> {
        let d = V3::from(self.dir);
        anyhow::ensure!(
            self.at_mm.iter().chain(&self.dir).all(|x| x.is_finite()) && d.norm() > 1e-6,
            "Loch {}: Ort bzw. Richtung ungültig",
            self.id
        );
        anyhow::ensure!(
            DIAMETER_RANGE.contains(&self.diameter_mm),
            "Loch {}: Durchmesser {} mm außerhalb {:?} mm",
            self.id,
            self.diameter_mm,
            DIAMETER_RANGE
        );
        anyhow::ensure!(
            DEPTH_RANGE.contains(&self.depth_mm),
            "Loch {}: Tiefe {} mm außerhalb {:?} mm",
            self.id,
            self.depth_mm,
            DEPTH_RANGE
        );
        Ok(())
    }

    fn axis(&self) -> (V3, V3) {
        (V3::from(self.at_mm), V3::from(self.dir).normalize())
    }

    /// Bohrkörper: Zylinder von `OVERSHOOT_MM` vor der Öffnung bis `depth_mm` in das Modell.
    pub fn cylinder(&self) -> Mesh {
        let (a, d) = self.axis();
        let seg = ((std::f32::consts::PI * self.diameter_mm / 0.25).ceil() as u32).clamp(24, 96);
        meshkit::primitives::cylinder(a - d * OVERSHOOT_MM, a + d * self.depth_mm, self.diameter_mm * 0.5, seg)
    }

    /// Liegt `p` im Bohrkörper (Radius um `margin` vergrößert)?
    pub fn contains(&self, p: V3, margin: f32) -> bool {
        let (a, d) = self.axis();
        let s = (p - a).dot(&d);
        if s < -OVERSHOOT_MM - margin || s > self.depth_mm + margin {
            return false;
        }
        let radial = ((p - a) - d * s).norm();
        radial <= self.diameter_mm * 0.5 + margin
    }

    /// Dasselbe Loch in einem anderen Rahmen: `point` bildet Punkte ab, `scale` Längen
    /// (gleichmäßige Skalierung). Die Richtung folgt aus zwei abgebildeten Punkten.
    pub fn mapped(&self, point: impl Fn(V3) -> V3, scale: f32) -> Hole {
        let (a, d) = self.axis();
        let a2 = point(a);
        let d2 = (point(a + d) - a2).try_normalize(1e-9).unwrap_or(d);
        Hole {
            at_mm: a2.into(),
            dir: d2.into(),
            diameter_mm: self.diameter_mm * scale,
            depth_mm: self.depth_mm * scale,
            ..self.clone()
        }
    }
}

/// Nächste freie Loch-ID.
pub fn next_id(holes: &[Hole]) -> u32 {
    holes.iter().map(|h| h.id + 1).max().unwrap_or(1)
}

/// Kennung eines Loch-Stands (FNV-1a über das JSON): gleich, solange sich nichts ändert.
pub fn holes_hash(holes: &[Hole]) -> String {
    let bytes = serde_json::to_vec(holes).unwrap_or_default();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Analyse-Rahmen eines Modells in Rotation `rot_deg`: Analyse = R · Modell + `off`.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub r: Rotation3<f32>,
    pub off: V3,
}

impl Frame {
    pub fn of(model: &Mesh, rot_deg: [f32; 3]) -> Self {
        let (_, off) = model.oriented(rot_deg);
        Self { r: meshkit::rotation_from_deg(rot_deg), off }
    }

    pub fn to_analysis(&self, p: V3) -> V3 {
        self.r * p + self.off
    }

    pub fn to_model(&self, p: V3) -> V3 {
        self.r.inverse() * (p - self.off)
    }

    /// Loch (Modellrahmen) im Analyse-Rahmen.
    pub fn hole_to_analysis(&self, h: &Hole) -> Hole {
        h.mapped(|p| self.to_analysis(p), 1.0)
    }

    /// Loch (Analyse-Rahmen) im Modellrahmen.
    pub fn hole_to_model(&self, h: &Hole) -> Hole {
        h.mapped(|p| self.to_model(p), 1.0)
    }
}

/// Seite einer Richtung in Alltagsbegriffen (Z oben, vorne = −Y).
pub fn side_label(n: V3) -> &'static str {
    let a = n.abs();
    if a.z >= a.x && a.z >= a.y {
        if n.z >= 0.0 { "oben" } else { "unten" }
    } else if a.y >= a.x {
        if n.y <= 0.0 { "vorne" } else { "hinten" }
    } else if n.x >= 0.0 {
        "rechts"
    } else {
        "links"
    }
}

#[cfg(test)]
mod tests;
