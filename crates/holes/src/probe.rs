//! Loch an einem frei gewählten Ort (Werkzeug „Loch setzen“): dieselben Prüfungen wie bei den
//! Vorschlägen ([`crate::suggest_holes`]), aber von der angeklickten Außenfläche aus.
//!
//! Rahmen: Ort und Normale stehen im Analyse-Rahmen wie die Vorschläge (Modell in Drucklage
//! `rotation_deg` gedreht, XY-Mitte der Hülle = 0, tiefster Punkt z = 0, z = Abstand zur
//! Platte; siehe [`Frame`]). Das Ergebnis ist ein [`Hole`] im Modellrahmen wie
//! [`crate::HoleSuggestion::to_hole`]. [`HoleProbe::hole_at_model`] nimmt Ort und Normale im
//! Modellrahmen.
//!
//! Prüfungen (Bohrrichtung `d` = −Normale, Öffnung am Klickpunkt):
//! - Gerade durch den Klickpunkt: dort beginnt Material (sonst [`HoleReject::NotOnSurface`]);
//!   davor bis über den Überstand hinaus frei ([`HoleReject::Blocked`]); die Wand ist höchstens
//!   so dick wie bei Vorschlägen ([`HoleReject::TooLong`]) und dahinter liegt genug freier Raum
//!   ([`HoleReject::NoCavity`]).
//! - Ring im Abstand Radius + 1 mm, parallel zur Achse: rundum Außenfläche nahe der Öffnung und
//!   Material über eine vergleichbare Strecke ([`HoleReject::RimTooNarrow`] – z. B. Klick auf
//!   den Rand eines Bechers, wo der Zylinder längs in der dünnen Wand liefe).
//! - Öffnung und Ring nicht auf Sichtflächen ([`HoleReject::Cosmetic`]).

use analyze::Cosmetic;
use meshkit::{Mesh, V3, rays::LineBvh};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    DIAMETER_RANGE, Frame, Hole, HolePurpose, MIN_DRAIN_DIAMETER_MM, OVERSHOOT_MM,
    ray::{RING_SAMPLES, flagged, ring_basis, ring_offset, solid_intervals},
    side_label,
    suggest::{CLEAR_MM, MAX_WALL_MM},
};

/// Material rund um ein gesetztes Loch (mm, Abstand Lochrand – Ringprobe).
const RIM_MM: f32 = 1.0;
/// So weit (mm) darf der Klickpunkt neben der getroffenen Fläche liegen.
const SNAP_MM: f32 = 0.1;
/// Außenfläche am Ring: höchstens so weit vor der Öffnungsebene (mm, Bohrkörper reicht
/// [`OVERSHOOT_MM`] hinaus; wie bei Vorschlägen).
const RISE_MM: f32 = OVERSHOOT_MM - 0.3;
/// Freiraum vor der Öffnung (mm): der Bohrkörper ragt [`OVERSHOOT_MM`] hinaus.
const FRONT_MM: f32 = OVERSHOOT_MM + 0.2;
/// Öffnung so nah an der Platte gilt bei Druck direkt auf der Platte als zugedeckt (mm).
const PLATE_MM: f32 = 0.5;

/// Warum an dieser Stelle kein Loch passt.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HoleReject {
    /// Klickpunkt nicht auf der Außenfläche (bzw. Normale ungültig oder nach innen)
    NotOnSurface,
    /// Hinter der Wand kein (genügend) freier Raum
    NoCavity,
    /// Rund um die Öffnung zu wenig Wand (Rand, Kante, dünne Wand längs angebohrt)
    RimTooNarrow,
    /// Wand dicker als [`MAX_WALL_MM`] (Kanal statt Loch)
    TooLong,
    /// Öffnung auf einer Sichtfläche
    Cosmetic,
    /// Durchmesser unter [`MIN_DRAIN_DIAMETER_MM`]: setzt sich mit Harz zu
    TooSmall,
    /// Öffnung verdeckt (Material direkt davor bzw. auf der Platte)
    Blocked,
}

impl HoleReject {
    /// Kurzer Hinweis für den Nutzer.
    pub fn text(&self) -> &'static str {
        match self {
            HoleReject::NotOnSurface => "Hier passt kein Loch – kein Punkt auf der Oberfläche",
            HoleReject::NoCavity => "Hier passt kein Loch – dahinter liegt kein Hohlraum",
            HoleReject::RimTooNarrow => "Hier passt kein Loch – zu wenig Wand um die Öffnung",
            HoleReject::TooLong => "Hier passt kein Loch – Wand zu dick",
            HoleReject::Cosmetic => "Hier passt kein Loch – Sichtfläche",
            HoleReject::TooSmall => "Loch zu klein – unter Ø 1,5 mm setzt es sich mit Harz zu",
            HoleReject::Blocked => "Hier passt kein Loch – die Öffnung wäre verdeckt",
        }
    }

    /// Rang, wenn mehrere Ringproben scheitern (höher = aussagekräftiger).
    fn rank(self) -> u8 {
        match self {
            HoleReject::Cosmetic => 3,
            HoleReject::Blocked => 2,
            HoleReject::RimTooNarrow => 1,
            _ => 0,
        }
    }
}

impl std::fmt::Display for HoleReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

impl std::error::Error for HoleReject {}

/// Gültiges Loch an der gewählten Stelle.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct HoleSpot {
    /// Loch im Modellrahmen (`id` 0 – vom Aufrufer zu vergeben, z. B. [`crate::next_id`]);
    /// Durchmesser auf [`DIAMETER_RANGE`] begrenzt, Tiefe = Wand + [`OVERSHOOT_MM`]
    pub hole: Hole,
    /// Wandstärke entlang der Bohrung (mm)
    pub wall_mm: f32,
    /// Seite der Öffnung in Alltagsbegriffen (Analyse-Rahmen: oben, unten, vorne …)
    pub side: String,
}

/// Vorbereitete Prüfung für ein Modell in einer Drucklage (Index einmal bauen, dann je Hover
/// bzw. Klick [`HoleProbe::hole_at`]: wenige Strahlen, Mikrosekunden).
pub struct HoleProbe {
    /// Modell im Analyse-Rahmen
    mesh: Mesh,
    bvh: LineBvh,
    frame: Frame,
    cos: Vec<bool>,
    /// Höhe des Modells im Analyse-Rahmen (mm)
    height: f32,
    on_plate: bool,
}

impl HoleProbe {
    /// `model` im Modellrahmen (wie bei [`crate::suggest_holes`]), Drucklage `rotation_deg`,
    /// Sichtflächen `cosmetic` (Richtungen im Modellrahmen, Dreiecks-Indizes von `model`).
    pub fn new(model: &Mesh, rotation_deg: [f32; 3], cosmetic: &Cosmetic) -> Self {
        let (mesh, off) = model.oriented(rotation_deg);
        let frame = Frame { r: meshkit::rotation_from_deg(rotation_deg), off };
        let height = mesh.bounds().max[2];
        Self { bvh: LineBvh::new(&mesh), cos: cosmetic.mask(model), mesh, frame, height, on_plate: false }
    }

    /// Druck direkt auf der Platte (ohne Stützen): Öffnungen an der Unterseite sind zugedeckt.
    pub fn on_plate(mut self, on_plate: bool) -> Self {
        self.on_plate = on_plate;
        self
    }

    /// Analyse-Rahmen des Modells.
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Wie [`Self::hole_at`], Ort und Normale im Modellrahmen.
    pub fn hole_at_model(&self, point: V3, normal: V3, diameter_mm: f32) -> Result<HoleSpot, HoleReject> {
        self.hole_at(self.frame.to_analysis(point), self.frame.r * normal, diameter_mm)
    }

    /// Loch mit Öffnung bei `point` auf der Außenfläche, gebohrt gegen die Flächennormale
    /// `normal` (nach außen; beides im Analyse-Rahmen), Durchmesser `diameter_mm`.
    pub fn hole_at(&self, point: V3, normal: V3, diameter_mm: f32) -> Result<HoleSpot, HoleReject> {
        if !diameter_mm.is_finite() {
            return Err(HoleReject::TooSmall);
        }
        let diameter = diameter_mm.clamp(*DIAMETER_RANGE.start(), *DIAMETER_RANGE.end());
        if diameter < MIN_DRAIN_DIAMETER_MM {
            return Err(HoleReject::TooSmall);
        }
        let out = normal.try_normalize(1e-9).filter(|n| n.iter().all(|x| x.is_finite()) && point.iter().all(|x| x.is_finite()));
        let Some(out) = out else { return Err(HoleReject::NotOnSurface) };
        let d = -out;
        let basis = ring_basis(d);

        // Achse: Material ab dem Klickpunkt
        let iv = self.intervals(point, d, basis).ok_or(HoleReject::NotOnSurface)?;
        let w = iv.iter().position(|&(_, b, _)| b > SNAP_MM).ok_or(HoleReject::NotOnSurface)?;
        let (a, b, _) = iv[w];
        if a.abs() > SNAP_MM {
            return Err(HoleReject::NotOnSurface);
        }
        let at = point + d * a;
        let entry = self.entry_face(at, d).ok_or(HoleReject::NotOnSurface)?;
        if flagged(&self.cos, entry) {
            return Err(HoleReject::Cosmetic);
        }
        if (self.on_plate && at.z < PLATE_MM) || (w > 0 && iv[w - 1].1 > a - FRONT_MM) {
            return Err(HoleReject::Blocked);
        }
        let wall = b - a;

        // Ring: rundum Außenfläche nahe der Öffnung und Material über eine vergleichbare Strecke
        let ring = diameter * 0.5 + RIM_MM;
        let mut worst: Option<HoleReject> = None;
        for k in 0..RING_SAMPLES {
            let q = at + ring_offset(basis, ring, k);
            if let Err(e) = self.ring_sample(q, d, basis, wall, ring) {
                worst = Some(worst.map_or(e, |w| if e.rank() > w.rank() { e } else { w }));
            }
        }
        if let Some(e) = worst {
            return Err(e);
        }

        if wall > MAX_WALL_MM {
            return Err(HoleReject::TooLong);
        }
        // dahinter frei (Hohlraum oder offenes Inneres)
        if iv.get(w + 1).is_some_and(|&(a2, _, _)| a2 - b < CLEAR_MM) {
            return Err(HoleReject::NoCavity);
        }

        let depth = (wall + OVERSHOOT_MM).clamp(*crate::DEPTH_RANGE.start(), *crate::DEPTH_RANGE.end());
        let purpose = self.purpose(at, out);
        let hole = Hole { id: 0, at_mm: at.into(), dir: d.into(), diameter_mm: diameter, depth_mm: depth, purpose };
        Ok(HoleSpot { hole: self.frame.hole_to_model(&hole), wall_mm: wall, side: side_label(out).into() })
    }

    /// Ringprobe bei `q` (in der Öffnungsebene) entlang der Bohrrichtung `d`.
    fn ring_sample(&self, q: V3, d: V3, basis: (V3, V3), wall: f32, ring: f32) -> Result<(), HoleReject> {
        let iv = self.intervals(q, d, basis).ok_or(HoleReject::RimTooNarrow)?;
        let k = iv.iter().position(|&(_, b, _)| b > 0.0).ok_or(HoleReject::RimTooNarrow)?;
        let (a, b, _) = iv[k];
        // Fläche weicht zurück (Kante, Rand) bzw. ragt vor (Ecke, Spalt)
        if a > 2.0 * ring {
            return Err(HoleReject::RimTooNarrow);
        }
        if a < -RISE_MM {
            return Err(HoleReject::Blocked);
        }
        if self.entry_face(q + d * a, d).is_some_and(|f| flagged(&self.cos, f)) {
            return Err(HoleReject::Cosmetic);
        }
        // Material rundum mindestens über eine vergleichbare Strecke (mehr ist unkritisch:
        // Loch nahe einer Innenecke)
        if b < wall - 2.0 * ring {
            return Err(HoleReject::RimTooNarrow);
        }
        if iv.get(k + 1).is_some_and(|&(a2, _, _)| a2 - b < CLEAR_MM) && b <= wall + 2.0 * ring {
            return Err(HoleReject::NoCavity);
        }
        Ok(())
    }

    /// Feste Abschnitte entlang der Geraden durch `q`; trifft sie genau Kanten, leicht versetzt.
    fn intervals(&self, q: V3, d: V3, (u, v): (V3, V3)) -> Option<Vec<(f32, f32, u32)>> {
        [V3::zeros(), u * 1e-3, v * 1e-3, (u + v) * 7e-4]
            .iter()
            .find_map(|o| solid_intervals(&self.bvh.hits(&self.mesh, q + o, d)))
    }

    /// Dreieck, durch das die Gerade bei `p` (t ≈ 0) in das Material eintritt.
    fn entry_face(&self, p: V3, d: V3) -> Option<u32> {
        let hits = self.bvh.hits(&self.mesh, p, d);
        hits.iter().filter(|h| h.entering).min_by(|x, y| x.t.abs().total_cmp(&y.t.abs())).map(|h| h.face)
    }

    /// Zweck wie bei Vorschlägen: Belüftung plattennah (Öffnung zur Platte bzw. untere Hälfte),
    /// Ablauf plattenfern (Öffnung von der Platte weg bzw. obere Hälfte).
    fn purpose(&self, at: V3, out: V3) -> HolePurpose {
        if out.z <= -0.5 {
            HolePurpose::Vent
        } else if out.z >= 0.5 || at.z >= 0.5 * self.height {
            HolePurpose::Drain
        } else {
            HolePurpose::Vent
        }
    }
}

/// Einmalige Prüfung ohne zwischengespeicherten Index (siehe [`HoleProbe::hole_at`]).
pub fn hole_at(
    mesh: &Mesh,
    rotation_deg: [f32; 3],
    point: V3,
    normal: V3,
    diameter_mm: f32,
    cosmetic: &Cosmetic,
) -> Result<HoleSpot, HoleReject> {
    HoleProbe::new(mesh, rotation_deg, cosmetic).hole_at(point, normal, diameter_mm)
}
