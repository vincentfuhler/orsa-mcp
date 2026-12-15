//! Deterministische Punktstützen v0.
//!
//! Ablauf `generate`:
//! 1. Versetztes XY-Raster (Abstand `spacing_mm`) → senkrechter Strahl je Rasterpunkt.
//!    Jeder Eintritt in das Modell von unten (Unterseite, flacher als `critical_angle_deg`)
//!    bekommt eine Stütze. Landung: Raft oder – falls darunter Modell liegt – auf dem Modell.
//! 2. Verifikation: Modell + Stützen + Raft rastern, Inseln suchen (Plattform = Halt).
//!    Jede Restinsel bekommt eine Stütze an ihrem Ankerpixel. Bis zu `island_passes` Runden.
//!
//! Eigene Herleitung (Raster-/Strahl-Ansatz); kein Code aus PrusaSlicer/UVtools (AGPL).
//! Siehe ARCHITECTURE.md §Algorithmen für Literatur und Roadmap (Baumstützen, Querstreben).
//!
//! Aufteilung (Konzept Stützen v2, A1):
//! - [`model`]: Datenmodell (`SupportSet`, `Support`, `Brace`, `Raft`, `Source`) – stabil, serde.
//! - [`geometry`]: `print_meshes` (Netz + `FaceRanges`) – einzige Geometrie-Quelle.
//! - dieses Modul: Erzeugung (`generate`, `regenerate`), Bearbeiten (`apply_edits`),
//!   Verifikation/Report. Erzeugungslogik ändert nur dieses Modul.

pub mod geometry;
pub mod model;
#[cfg(test)]
mod model_tests;

pub use geometry::{FaceRanges, GEOMETRY_VERSION, SupportFaces, convex_hull, print_meshes, print_scene};
pub use model::{Actor, Brace, LOCK_RADIUS_MM, Raft, SUPPORT_SET_VERSION, Source, Support, SupportDiff, SupportSet};

use analyze::{Cosmetic, Island, overhang_mask, raster::rasterize};
use meshkit::{Mesh, V3, rays::VerticalIndex};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SupportParams {
    /// Ø der Kontaktspitze am Modell (Narbengröße). Typisch 0.25–0.5.
    pub tip_diameter_mm: f32,
    pub shaft_diameter_mm: f32,
    pub base_diameter_mm: f32,
    pub tip_length_mm: f32,
    /// Wie tief die Spitze ins Modell ragt (sichere Verbindung).
    pub tip_penetration_mm: f32,
    /// Rasterabstand der Stützpunkte auf Überhängen (Dichte). Kleiner = dichter.
    pub spacing_mm: f32,
    pub critical_angle_deg: f32,
    /// Abstand Raft-Oberkante → tiefster Modellpunkt.
    pub lift_mm: f32,
    pub raft_thickness_mm: f32,
    pub raft_margin_mm: f32,
    /// Stützen dürfen auf dem Modell landen (sonst werden solche Punkte verworfen).
    pub allow_on_model: bool,
    /// Rasterpunkte auf Sichtflächen auslassen (Insel-Stützen werden trotzdem gesetzt).
    pub avoid_cosmetic: bool,
    /// Keine Stützen in geschlossenen Hohlräumen (wären nicht entfernbar).
    pub skip_closed_cavities: bool,
    pub island_passes: u32,
    /// Raster der Verifikation (Standard: min(0.1, Spitze/3)).
    pub verify_voxel_mm: Option<f32>,
    pub segments: u32,
}

impl Default for SupportParams {
    fn default() -> Self {
        Self {
            tip_diameter_mm: 0.35,
            shaft_diameter_mm: 0.9,
            base_diameter_mm: 2.0,
            tip_length_mm: 1.5,
            tip_penetration_mm: 0.25,
            spacing_mm: 2.5,
            critical_angle_deg: 40.0,
            lift_mm: 5.0,
            raft_thickness_mm: 1.0,
            raft_margin_mm: 1.5,
            allow_on_model: true,
            avoid_cosmetic: true,
            skip_closed_cavities: true,
            island_passes: 4,
            verify_voxel_mm: None,
            segments: 10,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    /// Stütze unter (x, y) setzen; `z` wählt bei mehreren Unterseiten die nächstgelegene.
    Add { x: f32, y: f32, z: Option<f32>, tip_diameter_mm: Option<f32>, shaft_diameter_mm: Option<f32> },
    Remove { id: u32 },
    /// Alle Stützen, deren Kontakt im Radius liegt (z optional).
    RemoveInRadius { x: f32, y: f32, z: Option<f32>, radius_mm: f32 },
    Move { id: u32, x: f32, y: f32, z: Option<f32> },
    SetSize { ids: Vec<u32>, tip_diameter_mm: Option<f32>, shaft_diameter_mm: Option<f32> },
    /// Verbleibende Inseln automatisch nachstützen.
    SupportIslands,
    /// Stützen sperren (bleiben beim Neu-Generieren) bzw. entsperren.
    SetLocked { ids: Vec<u32>, locked: bool },
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SupportReport {
    pub rotation_deg: [f32; 3],
    pub count: usize,
    /// [automatisch (Überhang/tiefster Punkt/Kante/Abzug), Insel, manuell/Claude]
    pub by_source: [usize; 3],
    pub on_model: usize,
    pub contacts_on_cosmetic: usize,
    pub skipped_points: usize,
    /// Nach Verifikation ohne Halt (Druck-Rahmen-z bereits in Analyse-Rahmen umgerechnet).
    pub unsupported_islands: Vec<Island>,
    pub model_z_offset_mm: f32,
    pub total_height_mm: f32,
    pub raft_size_mm: Option<[f32; 2]>,
    pub max_support_length_mm: f32,
    pub verify_voxel_mm: f32,
    pub warnings: Vec<String>,
    /// Liste (max. 300) – Koordinaten im Analyse-Rahmen.
    pub supports: Vec<Support>,
}

struct Ctx<'a> {
    m: &'a Mesh,
    idx: VerticalIndex<'a>,
    ov: Vec<bool>,
    cos: Vec<bool>,
    cavities: Option<(analyze::raster::Grid, Vec<Vec<u8>>)>,
}

impl<'a> Ctx<'a> {
    fn new(m: &'a Mesh, p: &SupportParams, cos: Vec<bool>) -> Self {
        let cavities = p.skip_closed_cavities.then(|| {
            let v = analyze::auto_voxel(m.bounds().size()).max(0.2);
            let g = rasterize(m, v, v, 2);
            let mask = analyze::closed_void_mask(&g, false);
            (g, mask)
        });
        Self { m, idx: VerticalIndex::new(m), ov: overhang_mask(m, p.critical_angle_deg, false, 0.05), cos, cavities }
    }

    /// Liegt die Stützsäule zwischen `lo` und `hi` (Analyse-Rahmen) in einem geschlossenen Hohlraum?
    fn in_closed_cavity(&self, x: f32, y: f32, lo: f32, hi: f32) -> bool {
        let Some((g, mask)) = &self.cavities else { return false };
        let k = (((lo + hi) * 0.5) / g.layer).floor();
        let (px, py) = g.to_px(x, y);
        if k < 0.0 || px < 0 || py < 0 || px as usize >= g.w || py as usize >= g.h {
            return false;
        }
        mask.get(k as usize).is_some_and(|l| l[g.idx(px as usize, py as usize)] == 1)
    }

    /// Kandidat unter (x, y): Eintrittstreffer + Landepunkt.
    fn probe(&self, x: f32, y: f32, z_hint: Option<f32>, need_overhang: bool) -> Option<(f32, Option<f32>, u32)> {
        let hits = self.idx.hits(x, y);
        let entries: Vec<usize> = (0..hits.len()).filter(|&i| hits[i].nz < 0.0).collect();
        let pick = match z_hint {
            Some(z) => entries
                .iter()
                .min_by(|&&a, &&b| (hits[a].z - z).abs().total_cmp(&(hits[b].z - z).abs()))
                .copied(),
            None => entries.first().copied(),
        }?;
        let h = hits[pick];
        if need_overhang && !self.ov[h.face as usize] {
            return None;
        }
        let landing = (0..pick).rev().find(|&j| hits[j].nz > 0.0).map(|j| hits[j].z);
        Some((h.z, landing, h.face))
    }
}

/// Stützen für `model` in Lage `rot_deg` neu erzeugen und verifizieren.
pub fn generate(model: &Mesh, rot_deg: [f32; 3], p: &SupportParams, cosmetic: &Cosmetic) -> (SupportSet, SupportReport) {
    let set = SupportSet::new(rot_deg, p.clone());
    generate_into(model, set, cosmetic)
}

/// Neu generieren mit neuen Parametern, gleiche Lage wie `prev`: gesperrte Stützen (und
/// Querstreben zwischen ihnen) bleiben mit ihrer ID erhalten, im Umkreis
/// [`LOCK_RADIUS_MM`] um ihre Kontakte entstehen keine Rasterstützen. Neue IDs setzen
/// `prev.next_id` fort, `rev` = `prev.rev + 1`.
pub fn regenerate(model: &Mesh, prev: &SupportSet, p: &SupportParams, cosmetic: &Cosmetic) -> (SupportSet, SupportReport) {
    let mut set = SupportSet::new(prev.rotation_deg, p.clone());
    set.supports = prev.locked().cloned().collect();
    set.braces = prev.braces.iter().filter(|b| set.get(b.a).is_some() && set.get(b.b).is_some()).cloned().collect();
    set.next_id = prev.next_id.max(set.supports.iter().map(|s| s.id + 1).max().unwrap_or(1));
    set.rev = prev.rev + 1;
    generate_into(model, set, cosmetic)
}

/// Erzeugung in einen (ggf. mit gesperrten Stützen vorbelegten) Satz.
fn generate_into(model: &Mesh, mut set: SupportSet, cosmetic: &Cosmetic) -> (SupportSet, SupportReport) {
    let p = set.params.clone();
    let p = &p;
    let rot_deg = set.rotation_deg;
    let (m, _) = model.oriented(rot_deg);
    let ctx = Ctx::new(&m, p, cosmetic.mask(model));
    let kept: Vec<V3> = set.supports.iter().map(|s| V3::from(s.contact)).collect();
    let mut skipped = 0;

    let b = m.bounds();
    let s = p.spacing_mm.max(0.3);
    let row_h = s * 0.866; // versetztes (hexagonales) Raster
    let mut row = 0;
    let mut y = b.min[1] + row_h * 0.5;
    while y <= b.max[1] {
        let mut x = b.min[0] + if row % 2 == 0 { s * 0.5 } else { s };
        while x <= b.max[0] {
            let hits = ctx.idx.hits(x, y);
            for i in 0..hits.len() {
                let h = hits[i];
                if h.nz >= 0.0 || !ctx.ov[h.face as usize] {
                    continue;
                }
                if kept.iter().any(|k| (k - V3::new(x, y, h.z)).norm() < LOCK_RADIUS_MM) {
                    continue;
                }
                if p.avoid_cosmetic && ctx.cos[h.face as usize] {
                    skipped += 1;
                    continue;
                }
                let landing = (0..i).rev().find(|&j| hits[j].nz > 0.0).map(|j| hits[j].z);
                if !try_push(&mut set, &ctx, [x, y, h.z], landing, h.face, Source::Overhang) {
                    skipped += 1;
                }
            }
            x += s;
        }
        y += row_h;
        row += 1;
    }

    let report = fix_islands(&mut set, &ctx, p.island_passes, skipped);
    (set, report)
}

fn try_push(set: &mut SupportSet, ctx: &Ctx, c: [f32; 3], landing: Option<f32>, face: u32, src: Source) -> bool {
    let p = &set.params;
    if let Some(lz) = landing
        && (!p.allow_on_model || c[2] - lz < 1.0 || ctx.in_closed_cavity(c[0], c[1], lz, c[2])) {
            return false;
        }
    let raft_z = -set.raft.lift_mm;
    let n = ctx.m.normal(face as usize);
    let s = Support {
        id: 0,
        contact: c,
        normal: Some([n.x, n.y, n.z]),
        landing: [c[0], c[1], landing.unwrap_or(raft_z)],
        on_model: landing.is_some(),
        tip_diameter_mm: p.tip_diameter_mm,
        shaft_diameter_mm: p.shaft_diameter_mm,
        base_diameter_mm: p.base_diameter_mm,
        source: src,
        cosmetic: ctx.cos.get(face as usize).copied().unwrap_or(false),
        locked: false,
        group: None,
    };
    set.push(s);
    true
}

fn fix_islands(set: &mut SupportSet, ctx: &Ctx, passes: u32, mut skipped: usize) -> SupportReport {
    for _ in 0..passes {
        let islands = verify(ctx.m, set).0;
        if islands.is_empty() {
            break;
        }
        let mut added = 0;
        for isl in islands {
            let (x, y) = (isl.anchor_mm[0], isl.anchor_mm[1]);
            let Some((z, landing, face)) = ctx.probe(x, y, Some(isl.z_mm), false) else {
                skipped += 1;
                continue;
            };
            let near = set.supports.iter().any(|s| {
                let d = V3::from(s.contact) - V3::new(x, y, z);
                d.norm() < 0.15
            });
            if near {
                continue;
            }
            if try_push(set, ctx, [x, y, z], landing, face, Source::Island) {
                added += 1;
            } else {
                skipped += 1;
            }
        }
        if added == 0 {
            break;
        }
    }
    report(ctx.m, set, skipped)
}

pub fn verify_voxel(p: &SupportParams) -> f32 {
    p.verify_voxel_mm.unwrap_or((p.tip_diameter_mm / 3.0).min(0.1)).max(0.03)
}

/// Rastert Druck-Szene, liefert Inseln (z im Analyse-Rahmen) und Voxelgröße.
pub fn verify(m: &Mesh, set: &SupportSet) -> (Vec<Island>, f32) {
    let (model, sup) = print_scene(m, set);
    let mut all = model;
    all.append(&sup);
    let v = verify_voxel(&set.params);
    let g = rasterize(&all, v, v, 2);
    let off = set.model_z_offset();
    let isl = analyze::islands(&g, true)
        .into_iter()
        .map(|mut i| {
            i.z_mm -= off;
            i
        })
        .collect();
    (isl, v)
}

pub fn report(m: &Mesh, set: &SupportSet, skipped: usize) -> SupportReport {
    let (islands, v) = verify(m, set);
    let mut by = [0usize; 3];
    for s in &set.supports {
        by[match s.source {
            Source::Island => 1,
            Source::Manual | Source::Assistant => 2,
            _ => 0,
        }] += 1;
    }
    let (sup, _) = print_meshes(set);
    let raft = set.supports.iter().any(|s| !s.on_model).then(|| {
        let b = sup.bounds();
        [b.size()[0], b.size()[1]]
    });
    let max_len = set.supports.iter().map(Support::length_mm).fold(0.0, f32::max);
    let off = set.model_z_offset();
    let total_h = m.bounds().max[2] + off;
    let mut w = Vec::new();
    if !islands.is_empty() {
        w.push(format!("{} Insel(n) weiterhin ohne Halt – edit_supports nötig", islands.len()));
    }
    let cos = set.supports.iter().filter(|s| s.cosmetic).count();
    if cos > 0 {
        w.push(format!("{cos} Kontakt(e) auf Sichtflächen"));
    }
    if max_len > 40.0 {
        w.push(format!("Längste Stütze {max_len:.0} mm – Knick-/Schwinggefahr, Querstreben fehlen in v0"));
    }
    let on_model = set.supports.iter().filter(|s| s.on_model).count();
    if on_model > 0 {
        w.push(format!("{on_model} Stütze(n) landen auf dem Modell (Narben auch unten)"));
    }
    SupportReport {
        rotation_deg: set.rotation_deg,
        count: set.supports.len(),
        by_source: by,
        on_model,
        contacts_on_cosmetic: cos,
        skipped_points: skipped,
        unsupported_islands: islands,
        model_z_offset_mm: off,
        total_height_mm: total_h,
        raft_size_mm: raft,
        max_support_length_mm: max_len,
        verify_voxel_mm: v,
        warnings: w,
        supports: set.supports.iter().take(300).cloned().collect(),
    }
}

/// Änderungen anwenden und verifizieren. `actor` bestimmt die Herkunft neuer Stützen
/// (`Manual` bzw. `Assistant`); bei [`Actor::User`] werden neue, verschobene und in der Größe
/// geänderte Stützen gesperrt. Erhöht `set.rev`. Bei `Err` kann `set` teilweise geändert sein
/// (Aufrufer arbeitet auf einer Kopie).
pub fn apply_edits(
    model: &Mesh,
    set: &mut SupportSet,
    ops: &[EditOp],
    cosmetic: &Cosmetic,
    actor: Actor,
) -> Result<SupportReport, String> {
    let (m, _) = model.oriented(set.rotation_deg);
    let ctx = Ctx::new(&m, &set.params, cosmetic.mask(model));
    let lock = actor == Actor::User;
    for op in ops {
        match op {
            EditOp::Add { x, y, z, tip_diameter_mm, shaft_diameter_mm } => {
                let (cz, landing, face) =
                    ctx.probe(*x, *y, *z, false).ok_or(format!("Keine Unterseite unter ({x}, {y})"))?;
                if !try_push(set, &ctx, [*x, *y, cz], landing, face, actor.source()) {
                    return Err(format!("Stütze bei ({x}, {y}) nicht möglich (Landung auf Modell verboten oder Spalt < 1 mm)"));
                }
                let s = set.supports.last_mut().unwrap();
                s.locked = lock;
                if let Some(t) = tip_diameter_mm {
                    s.tip_diameter_mm = *t;
                }
                if let Some(d) = shaft_diameter_mm {
                    s.shaft_diameter_mm = *d;
                }
            }
            EditOp::Remove { id } => {
                if set.remove(*id).is_none() {
                    return Err(format!("Stütze {id} existiert nicht"));
                }
            }
            EditOp::RemoveInRadius { x, y, z, radius_mm } => {
                set.retain(|s| {
                    let dx = s.contact[0] - x;
                    let dy = s.contact[1] - y;
                    let dz = z.map(|z| s.contact[2] - z).unwrap_or(0.0);
                    (dx * dx + dy * dy + dz * dz).sqrt() > *radius_mm
                });
            }
            EditOp::Move { id, x, y, z } => {
                let i = set.supports.iter().position(|s| s.id == *id).ok_or(format!("Stütze {id} existiert nicht"))?;
                let (cz, landing, face) =
                    ctx.probe(*x, *y, *z, false).ok_or(format!("Keine Unterseite unter ({x}, {y})"))?;
                let old = set.supports.remove(i);
                let next = set.next_id;
                if !try_push(set, &ctx, [*x, *y, cz], landing, face, old.source) {
                    set.supports.insert(i, old);
                    return Err("Neue Position nicht stützbar".into());
                }
                // gleiche ID und Stelle in der Liste, Maße/Gruppe bleiben
                let mut s = set.supports.pop().unwrap();
                set.next_id = next;
                s.id = old.id;
                s.tip_diameter_mm = old.tip_diameter_mm;
                s.shaft_diameter_mm = old.shaft_diameter_mm;
                s.base_diameter_mm = old.base_diameter_mm;
                s.group = old.group;
                s.locked = old.locked || lock;
                set.supports.insert(i, s);
            }
            EditOp::SetSize { ids, tip_diameter_mm, shaft_diameter_mm } => {
                for s in set.supports.iter_mut().filter(|s| ids.contains(&s.id)) {
                    s.locked |= lock;
                    if let Some(t) = tip_diameter_mm {
                        s.tip_diameter_mm = *t;
                    }
                    if let Some(d) = shaft_diameter_mm {
                        s.shaft_diameter_mm = *d;
                    }
                }
            }
            EditOp::SupportIslands => {
                let passes = set.params.island_passes;
                fix_islands(set, &ctx, passes, 0);
            }
            EditOp::SetLocked { ids, locked } => {
                for s in set.supports.iter_mut().filter(|s| ids.contains(&s.id)) {
                    s.locked = *locked;
                }
            }
        }
    }
    set.rev += 1;
    Ok(report(&m, set, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use testmodels as tm;

    fn run_gen(m: &Mesh, rot: [f32; 3]) -> (SupportSet, SupportReport) {
        generate(m, rot, &SupportParams::default(), &Cosmetic::default())
    }

    #[test]
    fn cube_lifted_fully_supported() {
        let (set, r) = run_gen(&tm::cube(), [0.0; 3]);
        assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
        // 20×20 mm bei 2.5 mm hex-Raster ≈ 70 Punkte
        assert!((50..=90).contains(&r.count), "{}", r.count);
        assert_eq!(r.on_model, 0);
        assert!(r.raft_size_mm.is_some());
        let (model, sup) = print_scene(&tm::cube().oriented([0.0; 3]).0, &set);
        assert!((model.bounds().min[2] - 6.0).abs() < 1e-4);
        assert!(sup.bounds().min[2].abs() < 1e-4);
    }

    #[test]
    fn island_hook_needs_island_or_overhang_support_on_tooth() {
        let (_, r) = run_gen(&tm::island_hook(), [0.0; 3]);
        assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
        // Der Zahn (z≈14 über Modellboden) muss mindestens eine Stütze haben
        assert!(r.supports.iter().any(|s| (s.contact[2] - 14.0).abs() < 0.2), "{:#?}", r.supports);
    }

    #[test]
    fn hollow_sphere_lifted_supported() {
        let (_, r) = run_gen(&tm::hollow_sphere(), [0.0; 3]);
        assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
        assert!(r.count > 5);
        assert_eq!(r.on_model, 0, "keine Stützen im geschlossenen Hohlraum");
        assert!(r.skipped_points > 0);
    }

    #[test]
    fn edits() {
        let m = tm::cube();
        let (mut set, r0) = run_gen(&m, [0.0; 3]);
        let first = set.supports[0].id;
        let r = apply_edits(&m, &mut set, &[EditOp::Remove { id: first }], &Cosmetic::default(), Actor::Assistant).unwrap();
        assert_eq!(r.count, r0.count - 1);
        let r = apply_edits(
            &m,
            &mut set,
            &[EditOp::Add { x: 0.0, y: 0.0, z: None, tip_diameter_mm: Some(0.5), shaft_diameter_mm: None }],
            &Cosmetic::default(),
            Actor::Assistant,
        )
        .unwrap();
        assert_eq!(r.count, r0.count);
        assert!(apply_edits(&m, &mut set, &[EditOp::Remove { id: 9999 }], &Cosmetic::default(), Actor::Assistant).is_err());
        let r = apply_edits(&m, &mut set, &[EditOp::RemoveInRadius { x: 0.0, y: 0.0, z: None, radius_mm: 100.0 }], &Cosmetic::default(), Actor::Assistant).unwrap();
        assert_eq!(r.count, 0);
        assert!(!r.unsupported_islands.is_empty());
        let r = apply_edits(&m, &mut set, &[EditOp::SupportIslands], &Cosmetic::default(), Actor::Assistant).unwrap();
        assert!(r.unsupported_islands.is_empty() && r.count >= 1);
    }
}
