//! Lochvorschläge zur aktuellen Lage.
//!
//! Regeln nach gängiger Praxis beim Bottom-up-Harzdruck (Hersteller- und Slicer-Leitfäden zum
//! Aushöhlen, z. B. Formlabs Support „Hollowing and drain holes“ sowie die Handbücher von
//! Lychee und Chitubox zu „drain holes“; nur die Regeln, kein Code übernommen):
//! - Harzfalle: Ablaufloch an der in Drucklage tiefsten Stelle der Mulde (das Teil hängt
//!   kopfüber an der Platte, „tief“ ist dort die plattenferne Seite = größtes z), damit das
//!   Harz beim Hochfahren abläuft.
//! - Saugnapf: Belüftungsloch am Muldenboden (plattennächste Stelle der Mulde), damit beim
//!   Abziehen Luft nachströmt statt Unterdruck aufzubauen.
//! - Geschlossener Hohlraum: mindestens zwei Löcher möglichst weit auseinander – Belüftung nahe
//!   der Platte (öffnet den Hohlraum früh im Druck), Ablauf an der in Drucklage tiefsten Stelle.
//! - Durchmesser 3 mm, bei Platzmangel 2,5 bzw. 2 mm (kleinere setzen sich mit Harz zu), Sichtflächen meiden, kürzester Weg
//!   durch die Wand, rundum genug Material (Mindestwandabstand), keine Kanäle durch dicke Wände.

use analyze::{Analysis, AnalysisParams, Cosmetic, PocketKind, PocketSite};
use meshkit::{Mesh, V3, rays::{LineHit, LineIndex}};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Frame, Hole, HolePurpose, OVERSHOOT_MM, side_label};

/// Ab diesen Werten schlagen wir Löcher vor (wie „Handeln“ in CLAUDE.md bzw. Gelb der
/// Risikokarte): Saugnapf ≥ 10 mm², Harzfalle ≥ 100 mm³, Hohlraum ≥ 50 mm³.
pub(crate) const MIN_CUP_MM2: f32 = 10.0;
pub(crate) const MIN_TRAP_MM3: f32 = 100.0;
pub(crate) const MIN_CAVITY_MM3: f32 = 50.0;
/// Standard-Durchmesser (Bedienkonzept L1: 3,0 mm); passt er nicht, kleiner versuchen.
pub const DEFAULT_DIAMETER_MM: f32 = 3.0;
/// Material rund um das Loch (Mindestwandabstand), mm.
const EDGE_MARGIN_MM: f32 = 0.6;
/// Dickere Wände nicht durchbohren (Kanal statt Loch), mm.
const MAX_WALL_MM: f32 = 8.0;
/// Freier Raum hinter der Öffnung, mm (das Harz muss abfließen können).
const CLEAR_MM: f32 = OVERSHOOT_MM + 2.0;

/// Bezug eines Vorschlags zur Mulde der Analyse.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct HoleZone {
    pub kind: PocketKind,
    /// Index in `suction_cups` / `resin_traps` / `closed_cavities` der Analyse
    pub index: usize,
    /// Kennzahl der Mulde: Saugnapf größte Fläche (mm²), sonst Volumen (mm³)
    pub value: f32,
    pub z_from_mm: f32,
    pub z_to_mm: f32,
}

/// Lochvorschlag im Analyse-Rahmen (Felder wie [`Hole`], ohne ID).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct HoleSuggestion {
    /// Mitte der Öffnung an der Außenfläche
    pub at_mm: [f32; 3],
    /// Bohrrichtung von der Öffnung in das Modell
    pub dir: [f32; 3],
    pub diameter_mm: f32,
    pub depth_mm: f32,
    pub purpose: HolePurpose,
    pub zone: HoleZone,
    /// Wandstärke entlang der Bohrung
    pub wall_mm: f32,
    /// Seite der Öffnung in Alltagsbegriffen (Analyse-Rahmen: oben, unten, vorne …)
    pub side: String,
    /// Kurzbegründung
    pub reason: String,
}

impl HoleSuggestion {
    /// Als Loch im Modellrahmen (`frame` des Modells, auf dem vorgeschlagen wurde).
    pub fn to_hole(&self, id: u32, frame: &Frame) -> Hole {
        let h = Hole {
            id,
            at_mm: self.at_mm,
            dir: self.dir,
            diameter_mm: self.diameter_mm,
            depth_mm: self.depth_mm,
            purpose: self.purpose,
        };
        frame.hole_to_model(&h)
    }
}

/// Vorschläge für Saugnäpfe, Harzfallen und geschlossene Hohlräume von `analysis` (Modell
/// `model` in Rotation `rotation_deg`, Analyse mit Rasterweite/Schichthöhe wie dort). Mulden,
/// für die sich kein Ort findet (nur über Sichtflächen, zu dicke Wand …), bleiben ohne Vorschlag.
pub fn suggest_holes(model: &Mesh, rotation_deg: [f32; 3], analysis: &Analysis, cosmetic: &Cosmetic) -> Vec<HoleSuggestion> {
    let (m, _) = model.oriented(rotation_deg);
    let params = AnalysisParams {
        voxel_mm: Some(analysis.voxel_mm),
        layer_mm: Some(analysis.layer_mm),
        on_plate: analysis.on_plate,
        max_list: 1000,
        ..Default::default()
    };
    let sites = analyze::pocket_sites(&m, &params);
    let cos = cosmetic.mask(model);
    let ctx = Ctx { idx: LineIndex::new(&m), cos, on_plate: analysis.on_plate };
    let mut out = Vec::new();
    let lists: [(PocketKind, &[analyze::Pocket]); 3] = [
        (PocketKind::SuctionCup, &analysis.suction_cups),
        (PocketKind::ResinTrap, &analysis.resin_traps),
        (PocketKind::ClosedCavity, &analysis.closed_cavities),
    ];
    for (kind, list) in lists {
        for (index, p) in list.iter().enumerate() {
            let value = if kind == PocketKind::SuctionCup { p.max_area_mm2 } else { p.volume_mm3 };
            let relevant = match kind {
                // wird später zum Hohlraum: dessen Löcher (Belüftung unten) lösen ihn mit
                PocketKind::SuctionCup => !p.becomes_closed && value >= MIN_CUP_MM2,
                PocketKind::ResinTrap => value >= MIN_TRAP_MM3,
                PocketKind::ClosedCavity => value >= MIN_CAVITY_MM3,
            };
            let Some(site) = relevant.then(|| find_site(&sites, kind, p)).flatten() else { continue };
            let zone = HoleZone { kind, index, value, z_from_mm: p.z_from_mm, z_to_mm: p.z_to_mm };
            let diameters: &[f32] = &[DEFAULT_DIAMETER_MM, 2.5, 2.0];
            let wants: Vec<(HolePurpose, &[[f32; 3]], V3)> = match kind {
                PocketKind::SuctionCup => vec![(HolePurpose::Vent, &site.bottom, -V3::z())],
                PocketKind::ResinTrap => vec![(HolePurpose::Drain, &site.top, V3::z())],
                PocketKind::ClosedCavity => {
                    vec![(HolePurpose::Vent, &site.bottom, -V3::z()), (HolePurpose::Drain, &site.top, V3::z())]
                }
            };
            let mut placed: Vec<Placed> = Vec::new();
            for (purpose, points, pref) in wants {
                let found = diameters.iter().find_map(|&d| ctx.best(points, pref, d * 0.5, &placed));
                if let Some(h) = found {
                    out.push(h.suggestion(purpose, &zone));
                    placed.push(h);
                }
            }
        }
    }
    out
}

fn find_site<'a>(sites: &'a [PocketSite], kind: PocketKind, p: &analyze::Pocket) -> Option<&'a PocketSite> {
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-3 * a.abs().max(1.0);
    sites.iter().find(|s| {
        s.kind == kind
            && close(s.pocket.z_from_mm, p.z_from_mm)
            && close(s.pocket.z_to_mm, p.z_to_mm)
            && close(s.pocket.volume_mm3, p.volume_mm3)
    })
}

struct Ctx<'a> {
    idx: LineIndex<'a>,
    cos: Vec<bool>,
    on_plate: bool,
}

/// Gefundener Ort (Analyse-Rahmen).
#[derive(Clone, Copy)]
struct Placed {
    /// Öffnung an der Außenfläche
    at: V3,
    /// Bohrrichtung nach außen (von der Mulde zur Öffnung)
    out: V3,
    r: f32,
    depth: f32,
    wall: f32,
    cost: f32,
}

impl Placed {
    fn suggestion(&self, purpose: HolePurpose, zone: &HoleZone) -> HoleSuggestion {
        let r3 = |v: V3| [r(v.x, 1000.0), r(v.y, 1000.0), r(v.z, 1000.0)];
        let side = side_label(self.out);
        let what = match zone.kind {
            PocketKind::SuctionCup => "Saugnapf: Belüftung am Muldenboden",
            PocketKind::ResinTrap => "Harzfalle: Ablauf an der in Drucklage tiefsten Stelle",
            PocketKind::ClosedCavity if purpose == HolePurpose::Vent => "Hohlraum: Belüftung nahe der Platte",
            PocketKind::ClosedCavity => "Hohlraum: Ablauf an der in Drucklage tiefsten Stelle",
        };
        HoleSuggestion {
            at_mm: r3(self.at),
            dir: r3(-self.out),
            diameter_mm: r(self.r * 2.0, 100.0),
            depth_mm: r(self.depth, 100.0),
            purpose,
            zone: zone.clone(),
            wall_mm: r(self.wall, 100.0),
            side: side.into(),
            reason: format!("{what}, Öffnung {side}, Wand {:.1} mm", self.wall).replace('.', ","),
        }
    }
}

fn r(x: f32, f: f32) -> f32 {
    (x * f).round() / f
}

/// Feste Abschnitte entlang einer Geraden (t aufsteigend; `None`, wenn die Schnitte nicht
/// sauber wechseln, z. B. bei Treffern genau auf Kanten).
fn solid_intervals(hits: &[LineHit]) -> Option<Vec<(f32, f32, u32)>> {
    let mut out = Vec::new();
    let mut start: Option<f32> = None;
    for h in hits {
        match (h.entering, start) {
            (true, None) => start = Some(h.t),
            (false, Some(a)) => {
                out.push((a, h.t, h.face));
                start = None;
            }
            _ => return None,
        }
    }
    start.is_none().then_some(out)
}

/// Gleichmäßig verteilte Richtungen (Fibonacci-Kugel) plus die sechs Achsen.
fn directions() -> Vec<V3> {
    let n = 320;
    let golden = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    let mut v: Vec<V3> = (0..n)
        .map(|i| {
            let z = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let rr = (1.0 - z * z).sqrt();
            let a = golden * i as f32;
            V3::new(rr * a.cos(), rr * a.sin(), z)
        })
        .collect();
    v.extend([V3::x(), -V3::x(), V3::y(), -V3::y(), V3::z(), -V3::z()]);
    v
}

impl Ctx<'_> {
    fn cosmetic(&self, face: u32) -> bool {
        self.cos.get(face as usize).copied().unwrap_or(false)
    }

    /// Bester Ort für ein Loch mit Radius `r` von einem der Mulden-Punkte aus (bevorzugte
    /// Richtung `pref`), nicht zu nah an schon gesetzten.
    fn best(&self, points: &[[f32; 3]], pref: V3, r: f32, placed: &[Placed]) -> Option<Placed> {
        let dirs = directions();
        let mut best: Option<Placed> = None;
        for (k, p) in points.iter().enumerate() {
            let p = V3::from(*p);
            for d in &dirs {
                let bias = 2.0 * (1.0 - d.dot(&pref)) + 0.3 * k as f32;
                if let Some(cut) = best.as_ref().map(|b| b.cost)
                    && bias >= cut
                {
                    continue;
                }
                if let Some(mut c) = self.eval(p, *d, r) {
                    c.cost += bias;
                    let apart = placed.iter().all(|q| (q.at - c.at).norm() > 4.0 * r.max(q.r));
                    if apart && best.as_ref().is_none_or(|b| c.cost < b.cost) {
                        best = Some(c);
                    }
                }
            }
        }
        best
    }

    /// Loch von Mulden-Punkt `p` aus in Richtung `d` (nach außen) mit Radius `r` prüfen.
    fn eval(&self, p: V3, d: V3, r: f32) -> Option<Placed> {
        let iv = solid_intervals(&self.idx.hits(p, d))?;
        // p liegt im Leerraum
        if iv.iter().any(|&(a, b, _)| a <= 0.0 && b >= 0.0) {
            return None;
        }
        let w = iv.iter().position(|&(a, _, _)| a > 0.0)?;
        let (a_w, b_w, exit_face) = iv[w];
        let wall = b_w - a_w;
        if wall > MAX_WALL_MM || self.cosmetic(exit_face) {
            return None;
        }
        // frei hinter der Öffnung (entweichend: kein weiteres Material; sonst Abstand)
        let escape = match iv.get(w + 1) {
            None => true,
            Some(&(a, _, _)) if a - b_w >= CLEAR_MM => false,
            Some(_) => return None,
        };
        let at = p + d * b_w;
        if self.on_plate && at.z < 0.5 {
            return None; // auf der Platte zugedeckt
        }
        let h_back = iv[..w].last().map_or(f32::INFINITY, |&(_, b, _)| -b);
        let back = (0.45 * h_back).min(1.0);
        // Ring um das Loch: rundum genau eine Wand, Öffnung nicht über einer Sichtfläche
        let helper = if d.z.abs() < 0.9 { V3::z() } else { V3::x() };
        let u = helper.cross(&d).normalize();
        let v = d.cross(&u);
        let ring = r + EDGE_MARGIN_MM;
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::TAU / 8.0;
            let q = p + (u * a.cos() + v * a.sin()) * ring;
            let ivq = solid_intervals(&self.idx.hits(q, d))?;
            let ahead: Vec<(f32, f32, u32)> = ivq.iter().copied().filter(|&(_, b, _)| b > -back).collect();
            let [(_, b, face), rest @ ..] = ahead.as_slice() else { return None };
            let (b, face) = (*b, *face);
            if self.cosmetic(face) || b > b_w + OVERSHOOT_MM - 0.3 || b < b_w - 2.0 * ring {
                return None;
            }
            match rest.first() {
                None => {}
                Some(&(a2, _, _)) if !escape && a2 - b >= CLEAR_MM => {}
                Some(_) => return None,
            }
        }
        let cost = b_w + if escape { 0.0 } else { 5.0 };
        Some(Placed { at, out: d, r, depth: b_w + back, wall, cost })
    }
}
