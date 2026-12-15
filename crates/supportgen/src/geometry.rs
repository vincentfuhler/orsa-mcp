//! Druckgeometrie aus dem Datenmodell – die **einzige** Stelle, an der Stützen-Netze entstehen
//! (Verifikation, Engine-Slice, ORSA-Anzeige/-Slice).

use crate::model::SupportSet;
use meshkit::{Mesh, V3, primitives};
use nalgebra::Vector2;
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Version der Geometrie aus `print_meshes`. Erhöhen, sobald sich das Netz für gleiche Daten
/// ändert (ORSA vergleicht sie mit seiner eingebauten Engine).
pub const GEOMETRY_VERSION: u32 = 1;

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
    let mut raft_pts: Vec<Vector2<f32>> = Vec::new();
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
            let base_r = s.base_diameter_mm * 0.5;
            let b0 = V3::new(c.x, c.y, raft_top - 0.2);
            let b1 = V3::new(c.x, c.y, raft_top + base_h);
            let t = V3::new(c.x, c.y, (c.z - tl).max(b1.z));
            out.append(&primitives::frustum(b0, base_r, b1, r, seg));
            if t.z > b1.z {
                out.append(&primitives::cylinder(b1, t, r, seg));
            }
            out.append(&primitives::frustum(t, r, top, tip_r, seg));
            let rr = base_r + set.raft.margin_mm;
            for k in 0..12 {
                let a = k as f32 / 12.0 * std::f32::consts::TAU;
                raft_pts.push(Vector2::new(c.x + rr * a.cos(), c.y + rr * a.sin()));
            }
        }
        ranges.supports.push(SupportFaces { id: s.id, faces: start..out.faces.len() as u32 });
    }
    for b in &set.braces {
        let start = out.faces.len() as u32;
        if let (Some(sa), Some(sb)) = (set.get(b.a), set.get(b.b)) {
            let pa = V3::new(sa.contact[0], sa.contact[1], b.z_mm[0] + off);
            let pb = V3::new(sb.contact[0], sb.contact[1], b.z_mm[1] + off);
            if (pb - pa).norm() > 1e-4 {
                out.append(&primitives::cylinder(pa, pb, b.diameter_mm * 0.5, seg));
            }
        }
        ranges.braces.push(start..out.faces.len() as u32);
    }
    if raft_pts.len() >= 3 {
        let start = out.faces.len() as u32;
        let hull = convex_hull(raft_pts);
        out.append(&primitives::extrude(&hull, 0.0, raft_top));
        ranges.raft = Some(start..out.faces.len() as u32);
    }
    (out, ranges)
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
