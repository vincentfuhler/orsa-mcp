//! Druckgeometrie aus dem Datenmodell – die **einzige** Stelle, an der Stützen-Netze entstehen
//! (Verifikation, Engine-Slice, ORSA-Anzeige/-Slice).
//!
//! Regeln, die hier für **alle** Daten gelten (auch Claude-/Nutzer-Änderungen und alte Stände):
//! - **Fuß** (Konzept B4): Ø = max(`base_diameter_mm`, 2,0, 2,2 · Schaft-Ø) – nie ein
//!   umgekehrter Kegel unter einem dicken Schaft ([`foot_diameter`]).
//! - **Raft je Gruppe:** Füße, deren Pads (Fuß-Radius + Rand) weniger als [`RAFT_GAP_MM`]
//!   auseinanderliegen, bilden eine Gruppe mit konvexer Hülle – aber nur, solange die Hülle nicht
//!   über leere Grundfläche wächst (L-/Ring-förmige Reihen zerfallen in mehrere Hüllen);
//!   einzelne Füße bekommen ein rundes Pad ([`raft_outlines`]).

use crate::model::{Support, SupportSet};
use meshkit::{Mesh, V3, primitives};
use nalgebra::Vector2;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Version der Geometrie aus `print_meshes`. Erhöhen, sobald sich das Netz für gleiche Daten
/// ändert (ORSA vergleicht sie mit seiner eingebauten Engine).
/// v2: Fuß-Regel (Ø ≥ 2,2 · Schaft, ≥ 2,0 mm) und Raft je Gruppe statt einer Hülle um alle Füße.
pub const GEOMETRY_VERSION: u32 = 2;

/// Kleinster Fuß-Ø auf dem Raft (mm, Konzept B4).
pub const MIN_FOOT_DIAMETER_MM: f32 = 2.0;
/// Fuß-Ø je mm Schaft-Ø (Konzept B4).
pub const FOOT_PER_SHAFT: f32 = 2.2;
/// Raft-Pads, deren Ränder höchstens so weit auseinanderliegen, gehören zu einer Gruppe (mm).
/// Schmalere Spalte zwischen zwei Pads sind kaum zu reinigen und lassen nur schwache Einzelpads
/// stehen; eine gemeinsame Platte hält besser. Weiter auseinander → getrennte Pads, kein
/// Raft-Teppich über leerer Grundfläche. Startwert, unkalibriert.
pub const RAFT_GAP_MM: f32 = 2.0;
/// Ecken eines runden Raft-Pads (wie v1).
const PAD_SEGMENTS: usize = 12;

/// Fuß-Ø einer Raft-Stütze, wie er gedruckt wird: max(`base_diameter_mm`, 2,0, 2,2 · Schaft-Ø).
pub fn foot_diameter(s: &Support) -> f32 {
    s.base_diameter_mm.max(MIN_FOOT_DIAMETER_MM).max(FOOT_PER_SHAFT * s.shaft_diameter_mm)
}

/// Dreiecksbereich einer Stütze im Netz von [`print_meshes`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SupportFaces {
    pub id: u32,
    pub faces: Range<u32>,
}

/// Zuordnung Dreiecke → Einträge des `SupportSet` (Picking/Hervorhebung).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FaceRanges {
    /// In Reihenfolge von `set.supports`, lückenlos ab Dreieck 0.
    pub supports: Vec<SupportFaces>,
    /// In Reihenfolge von `set.braces` (leer, falls eine Stützen-ID fehlt).
    pub braces: Vec<Range<u32>>,
    /// Raft (falls vorhanden) – immer der letzte Bereich.
    pub raft: Option<Range<u32>>,
}

impl FaceRanges {
    /// ID der Stütze, zu der Dreieck `face` gehört.
    pub fn support_at(&self, face: u32) -> Option<u32> {
        let i = self.supports.partition_point(|r| r.faces.end <= face);
        self.supports.get(i).filter(|r| r.faces.contains(&face)).map(|r| r.id)
    }

    /// Dreiecksbereich der Stütze `id`.
    pub fn of(&self, id: u32) -> Option<Range<u32>> {
        self.supports.iter().find(|r| r.id == id).map(|r| r.faces.clone())
    }
}

/// Stützen, Querstreben und Raft als ein Netz im **Druck-Rahmen** (Plattform z = 0, XY wie
/// Analyse-Rahmen; Modell liegt um `set.model_z_offset()` angehoben).
///
/// Reihenfolge: Stützen (wie `set.supports`), Querstreben, Raft.
pub fn print_meshes(set: &SupportSet) -> (Mesh, FaceRanges) {
    let p = &set.params;
    let off = set.model_z_offset();
    let mut out = Mesh::default();
    let mut ranges = FaceRanges::default();
    let seg = p.segments.max(6);
    let raft_top = set.raft.thickness_mm;
    let pen = p.tip_penetration_mm;
    let tl = p.tip_length_mm;
    for s in &set.supports {
        let start = out.faces.len() as u32;
        let tip_r = s.tip_diameter_mm * 0.5;
        let r = s.shaft_diameter_mm * 0.5;
        let c = V3::from(s.contact) + V3::new(0.0, 0.0, off);
        let top = c + V3::new(0.0, 0.0, pen);
        if s.on_model {
            let l = V3::from(s.landing) + V3::new(0.0, 0.0, off);
            let gap = c.z - l.z;
            if gap < 2.0 * tl {
                let mid = V3::new(c.x, c.y, (c.z + l.z) * 0.5);
                out.append(&primitives::frustum(l - V3::z() * pen, tip_r, mid, r.min(gap * 0.4), seg));
                out.append(&primitives::frustum(mid, r.min(gap * 0.4), top, tip_r, seg));
            } else {
                let lb = l - V3::z() * pen;
                let lt = l + V3::z() * tl;
                let t = c - V3::z() * tl;
                out.append(&primitives::frustum(lb, tip_r, lt, r, seg));
                out.append(&primitives::cylinder(lt, t, r, seg));
                out.append(&primitives::frustum(t, r, top, tip_r, seg));
            }
        } else {
            let base_h = 1.0f32;
            let base_r = foot_diameter(s) * 0.5;
            let b0 = V3::new(c.x, c.y, raft_top - 0.2);
            let b1 = V3::new(c.x, c.y, raft_top + base_h);
            let t = V3::new(c.x, c.y, (c.z - tl).max(b1.z));
            out.append(&primitives::frustum(b0, base_r, b1, r, seg));
            if t.z > b1.z {
                out.append(&primitives::cylinder(b1, t, r, seg));
            }
            out.append(&primitives::frustum(t, r, top, tip_r, seg));
        }
        ranges.supports.push(SupportFaces { id: s.id, faces: start..out.faces.len() as u32 });
    }
    for b in &set.braces {
        let start = out.faces.len() as u32;
        if let (Some(sa), Some(sb)) = (set.get(b.a), set.get(b.b)) {
            let pa = V3::new(sa.contact[0], sa.contact[1], b.z_mm[0] + off);
            let pb = V3::new(sb.contact[0], sb.contact[1], b.z_mm[1] + off);
            if (pb - pa).norm() > 1e-4 {
                // dünn: 6 Ecken genügen (Abweichung vom Kreis < 0,05 mm bei Ø 0,6 mm)
                out.append(&primitives::cylinder(pa, pb, b.diameter_mm * 0.5, 6));
            }
        }
        ranges.braces.push(start..out.faces.len() as u32);
    }
    let outlines = raft_outlines(set);
    if !outlines.is_empty() {
        let start = out.faces.len() as u32;
        for hull in &outlines {
            out.append(&primitives::extrude(hull, 0.0, raft_top));
        }
        ranges.raft = Some(start..out.faces.len() as u32);
    }
    (out, ranges)
}

/// Rundes Pad (12-Eck wie v1) um einen Fuß.
fn pad(c: Vector2<f32>, rr: f32) -> Vec<Vector2<f32>> {
    (0..PAD_SEGMENTS)
        .map(|k| {
            let a = k as f32 / PAD_SEGMENTS as f32 * std::f32::consts::TAU;
            Vector2::new(c.x + rr * a.cos(), c.y + rr * a.sin())
        })
        .collect()
}

/// Fläche eines einfachen Polygons (mm², Betrag).
pub fn polygon_area(p: &[Vector2<f32>]) -> f32 {
    let n = p.len();
    (0..n).map(|i| p[i].x * p[(i + 1) % n].y - p[(i + 1) % n].x * p[i].y).sum::<f32>().abs() * 0.5
}

/// Umrisse des Rafts (XY, Analyse- = Druck-Rahmen): je Gruppe eine konvexe Hülle, Reihenfolge
/// nach der ersten Stütze der Gruppe in `set.supports`. Leer ohne Raft-Stützen.
///
/// Gruppen (Kruskal über Fuß-Abstände, kürzeste zuerst, deterministisch): Zwei Füße sind
/// Nachbarn, wenn der Spalt zwischen ihren Pads (Radius Fuß + `raft.margin_mm`) höchstens
/// [`RAFT_GAP_MM`] beträgt. Zwei Gruppen werden nur vereinigt, wenn die gemeinsame Hülle kaum
/// größer ist als beide Hüllen zusammen plus der Steg über den Spalt (Zuwachs ≤ Steg + ¼ der
/// kleineren Hülle). Gerade Reihen und flächige Felder wachsen so zu einer Platte zusammen; eine
/// Ecke aus zwei langen Reihen (L, Ring um einen Rand) würde die leere Fläche dazwischen füllen und
/// bleibt in getrennten Hüllen (die sich an der Ecke überlappen dürfen – Slicer und Verifikation
/// füllen nach Nonzero-Regel).
pub fn raft_outlines(set: &SupportSet) -> Vec<Vec<Vector2<f32>>> {
    let margin = set.raft.margin_mm;
    let feet: Vec<(Vector2<f32>, f32)> = set
        .supports
        .iter()
        .filter(|s| !s.on_model)
        .map(|s| (Vector2::new(s.contact[0], s.contact[1]), foot_diameter(s) * 0.5 + margin))
        .collect();
    let n = feet.len();
    if n == 0 {
        return Vec::new();
    }
    // Nachbarpaare (Sweep über x)
    let max_rr = feet.iter().map(|f| f.1).fold(0.0, f32::max);
    let reach = 2.0 * max_rr + RAFT_GAP_MM;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| feet[a].0.x.total_cmp(&feet[b].0.x).then(a.cmp(&b)));
    let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
    for (k, &i) in order.iter().enumerate() {
        for &j in &order[k + 1..] {
            if feet[j].0.x - feet[i].0.x > reach {
                break;
            }
            let d = (feet[j].0 - feet[i].0).norm();
            if d <= feet[i].1 + feet[j].1 + RAFT_GAP_MM {
                pairs.push((d, i.min(j), i.max(j)));
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut parent: Vec<usize> = (0..n).collect();
    let mut hulls: Vec<Vec<Vector2<f32>>> = feet.iter().map(|&(c, rr)| convex_hull(pad(c, rr))).collect();
    let mut areas: Vec<f32> = hulls.iter().map(|h| polygon_area(h)).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for (d, i, j) in pairs {
        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
        if a == b {
            continue;
        }
        let mut pts = hulls[a].clone();
        pts.extend_from_slice(&hulls[b]);
        let h = convex_hull(pts);
        let area = polygon_area(&h);
        let gap = (d - feet[i].1 - feet[j].1).max(0.0);
        let bridge = gap * (feet[i].1 + feet[j].1);
        if area - areas[a] - areas[b] > bridge + 0.25 * areas[a].min(areas[b]) {
            continue;
        }
        let (keep, gone) = (a.min(b), a.max(b));
        parent[gone] = keep;
        hulls[keep] = h;
        areas[keep] = area;
        hulls[gone] = Vec::new();
    }
    (0..n).filter(|&i| find(&mut parent, i) == i).map(|i| std::mem::take(&mut hulls[i])).collect()
}

/// Gesamtfläche des Rafts (mm², Summe der Gruppen-Hüllen; Überlappungen an Ecken doppelt).
pub fn raft_area_mm2(set: &SupportSet) -> f32 {
    raft_outlines(set).iter().map(|h| polygon_area(h)).sum()
}

/// Modell (angehoben) und Stützen-Netz im Druck-Rahmen – für Verifikation, Render, Slice.
pub fn print_scene(m_oriented: &Mesh, set: &SupportSet) -> (Mesh, Mesh) {
    let mut model = m_oriented.clone();
    model.translate(V3::new(0.0, 0.0, set.model_z_offset()));
    (model, print_meshes(set).0)
}

pub fn convex_hull(mut p: Vec<Vector2<f32>>) -> Vec<Vector2<f32>> {
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let cross = |o: Vector2<f32>, a: Vector2<f32>, b: Vector2<f32>| (a - o).x * (b - o).y - (a - o).y * (b - o).x;
    let mut lower: Vec<Vector2<f32>> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], q) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<Vector2<f32>> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], q) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}
