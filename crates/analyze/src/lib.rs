//! Druckbarkeits-Analyse pro Orientierung: Inseln, Überhänge, Saugnäpfe, Harzfallen,
//! geschlossene Hohlräume, Querschnittsfläche (Abzugskraft-Proxy), Narben auf Sichtflächen.
//!
//! Koordinaten: „Analyse-Rahmen“ = rotiertes Modell, XY auf Bounding-Box-Mitte zentriert,
//! tiefster Punkt bei z = 0. Alle z-Werte = Höhe über dem tiefsten Modellpunkt.

pub mod components;
pub mod raster;

use components::{label, void_pass};
use meshkit::{Mesh, V3};
use raster::{Grid, rasterize};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AnalysisParams {
    /// XY-Rasterweite in mm (Standard: automatisch, ~1/200 der größten Kante, 0.05–1.0).
    pub voxel_mm: Option<f32>,
    /// Schichthöhe der Analyse in mm (Standard: = voxel_mm). Druckdatei nutzt die Profilhöhe.
    pub layer_mm: Option<f32>,
    /// Flächen flacher als dieser Winkel zur Horizontalen (nach unten zeigend) brauchen Stützen.
    pub critical_angle_deg: f32,
    /// true = Modell steht direkt auf der Plattform (ohne Stützen/Raft).
    pub on_plate: bool,
    /// Max. Anzahl gelisteter Einzelbefunde je Kategorie.
    pub max_list: usize,
}

impl Default for AnalysisParams {
    fn default() -> Self {
        Self { voxel_mm: None, layer_mm: None, critical_angle_deg: 40.0, on_plate: false, max_list: 20 }
    }
}

/// Sichtflächen („keine Stützennarben hier“), in **Modellkoordinaten** (vor der Rotation).
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Cosmetic {
    /// Flächen, deren Normale innerhalb `angle_deg` um `dir` liegt.
    pub cones: Vec<NormalCone>,
    /// Explizite Dreiecksindizes.
    pub faces: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct NormalCone {
    pub dir: [f32; 3],
    pub angle_deg: f32,
}

impl Cosmetic {
    pub fn is_empty(&self) -> bool {
        self.cones.is_empty() && self.faces.is_empty()
    }
    pub fn mask(&self, model: &Mesh) -> Vec<bool> {
        let mut m = vec![false; model.faces.len()];
        if self.is_empty() {
            return m;
        }
        let cones: Vec<(V3, f32)> = self
            .cones
            .iter()
            .map(|c| (V3::from(c.dir).normalize(), c.angle_deg.to_radians().cos()))
            .collect();
        for (i, flag) in m.iter_mut().enumerate() {
            let n = model.normal(i);
            *flag = cones.iter().any(|(d, c)| n.dot(d) >= *c);
        }
        for &f in &self.faces {
            if let Some(x) = m.get_mut(f as usize) {
                *x = true;
            }
        }
        m
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Analysis {
    pub rotation_deg: [f32; 3],
    pub size_mm: [f32; 3],
    pub volume_mm3: f32,
    pub voxel_mm: f32,
    pub layer_mm: f32,
    pub on_plate: bool,
    pub layers_at_50um: u32,
    pub overhang: Overhang,
    pub islands: Islands,
    pub cross_section: CrossSection,
    pub suction_cups: Vec<Pocket>,
    pub resin_traps: Vec<Pocket>,
    pub closed_cavities: Vec<Pocket>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Overhang {
    pub critical_angle_deg: f32,
    pub area_mm2: f32,
    /// Davon auf Sichtflächen → dort würden Stützennarben entstehen.
    pub cosmetic_area_mm2: f32,
    /// Waagrechte (±5°) nach unten zeigende Fläche – größter Anteil an Abzugskraft/Stützbedarf.
    pub flat_down_area_mm2: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Islands {
    pub count: usize,
    pub total_area_mm2: f32,
    pub items: Vec<Island>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Island {
    pub layer: usize,
    pub z_mm: f32,
    pub area_mm2: f32,
    pub centroid_mm: [f32; 2],
    /// Ein Pixel garantiert innerhalb der Insel (Zentroid kann bei C-Formen außerhalb liegen).
    pub anchor_mm: [f32; 2],
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct CrossSection {
    pub max_area_mm2: f32,
    pub max_area_z_mm: f32,
    pub mean_area_mm2: f32,
    /// Größter Flächensprung zwischen zwei Schichten.
    pub max_jump_mm2: f32,
    /// Querschnitt + abgeschlossene Saugnapf-Fläche: Proxy für die Abzugskraft.
    pub max_peel_area_mm2: f32,
    pub max_peel_z_mm: f32,
    /// [z_mm, Fläche_mm2], auf ≤ 48 Stützstellen verdichtet (Maximum je Abschnitt).
    pub profile: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Pocket {
    pub z_from_mm: f32,
    pub z_to_mm: f32,
    pub max_area_mm2: f32,
    pub volume_mm3: f32,
    pub centroid_mm: [f32; 2],
    /// Nur Saugnäpfe: Hohlraum wird später vollständig geschlossen.
    pub becomes_closed: bool,
}

pub fn auto_voxel(size: [f32; 3]) -> f32 {
    let m = size[0].max(size[1]).max(size[2]);
    (m / 200.0).clamp(0.05, 1.0)
}

/// Rasterweite und Schichthöhe (mm), mit denen [`analyze_oriented`] ein Modell der Größe `size`
/// (Analyse-Rahmen) rastert: `p.voxel_mm`/`p.layer_mm` bzw. automatisch, gedeckelt durch das
/// Speicherbudget (~150 M Voxel).
pub fn grid_steps(size: [f32; 3], p: &AnalysisParams) -> (f32, f32) {
    let mut voxel = p.voxel_mm.unwrap_or_else(|| auto_voxel(size));
    let mut layer = p.layer_mm.unwrap_or(voxel);
    let est = |v: f32, l: f32| (size[0] / v + 4.0) * (size[1] / v + 4.0) * (size[2] / l + 1.0);
    while est(voxel, layer) > 150e6 {
        voxel *= 1.25;
        layer *= 1.25;
    }
    (voxel, layer)
}

/// Komplettanalyse eines Modells (Modellkoordinaten) in Rotation `rot_deg`.
pub fn analyze(model: &Mesh, rot_deg: [f32; 3], p: &AnalysisParams, cosmetic: &Cosmetic) -> Analysis {
    let (m, _) = model.oriented(rot_deg);
    let cos_mask = cosmetic.mask(model);
    analyze_oriented(&m, rot_deg, p, &cos_mask)
}

pub fn analyze_oriented(m: &Mesh, rot_deg: [f32; 3], p: &AnalysisParams, cos_mask: &[bool]) -> Analysis {
    let b = m.bounds();
    let size = b.size();
    let (voxel, layer) = grid_steps(size, p);
    let grid = rasterize(m, voxel, layer, 2);

    let overhang = overhang_stats(m, p.critical_angle_deg, p.on_plate, layer, cos_mask);
    let isl = islands(&grid, p.on_plate);
    let mut islands_out = Islands {
        count: isl.len(),
        total_area_mm2: isl.iter().map(|i| i.area_mm2).sum(),
        items: isl.clone(),
    };
    islands_out.items.truncate(p.max_list);

    // Leerräume
    let px_area = grid.px_area();
    let voids = pocket_sets(&grid, p.on_plate, p.max_list);
    let pocket_area_layer = voids.pocket_area_layer;
    let only = |v: Vec<(Pocket, Acc)>| v.into_iter().map(|(p, _)| p).collect::<Vec<_>>();
    let suction_cups = only(voids.suction_cups);
    let resin_traps = only(voids.resin_traps);
    let closed_cavities = only(voids.closed_cavities);

    // Querschnitt
    let areas: Vec<f32> = grid
        .layers
        .iter()
        .map(|l| l.iter().map(|&v| v as u32).sum::<u32>() as f32 * px_area)
        .collect();
    let cross_section = cross_section_stats(&areas, &pocket_area_layer, px_area, layer);

    let mut a = Analysis {
        rotation_deg: rot_deg,
        size_mm: size,
        volume_mm3: m.volume(),
        voxel_mm: voxel,
        layer_mm: layer,
        on_plate: p.on_plate,
        layers_at_50um: (size[2] / 0.05).ceil() as u32,
        overhang,
        islands: islands_out,
        cross_section,
        suction_cups,
        resin_traps,
        closed_cavities,
        warnings: Vec::new(),
    };
    a.warnings = warnings(&a);
    a
}

/// Maske geschlossener Hohlräume (1 = Leerraum ohne Verbindung nach außen), je Schicht.
pub fn closed_void_mask(g: &Grid, on_plate: bool) -> Vec<Vec<u8>> {
    let bu = void_pass(g, true, !on_plate, true);
    let mut uf = bu.uf;
    (0..g.layers.len())
        .map(|k| {
            let lab = label(&g.layers[k], g.w, g.h, 0, false);
            let closed: Vec<bool> = bu.nodes_per_layer[k]
                .iter()
                .map(|&n| {
                    let r = uf.find(n);
                    !uf.vented[r as usize]
                })
                .collect();
            lab.label
                .iter()
                .map(|&l| (l != u32::MAX && closed[l as usize]) as u8)
                .collect()
        })
        .collect()
}

/// Abzugsfläche je Schicht in mm² (Proxy für die Abzugskraft): Querschnitt + abgeschlossene
/// Saugnapf-Fläche – wie `CrossSection::max_peel_area_mm2`, aber in voller Auflösung (eine Zahl
/// je Schicht von `g`). `on_plate` wie in [`AnalysisParams`].
pub fn peel_areas(g: &Grid, on_plate: bool) -> Vec<f32> {
    let bu = void_pass(g, true, !on_plate, true);
    let mut cup = vec![0u32; g.layers.len()];
    for e in &bu.events {
        cup[e.layer] += e.area_px;
    }
    g.layers
        .iter()
        .zip(cup)
        .map(|(l, c)| (l.iter().map(|&v| v as u32).sum::<u32>() + c) as f32 * g.px_area())
        .collect()
}

/// Saugnäpfe, Harzfallen und geschlossene Hohlräume eines Rasters (je Mulde Kennzahlen wie in
/// [`Analysis`] samt Sammler mit den Leerraum-Komponenten ihrer untersten und obersten Schicht).
struct PocketSets {
    suction_cups: Vec<(Pocket, Acc)>,
    resin_traps: Vec<(Pocket, Acc)>,
    closed_cavities: Vec<(Pocket, Acc)>,
    /// Abgeschlossene Saugnapf-Fläche je Schicht (Pixel), für die Abzugsfläche
    pocket_area_layer: Vec<u32>,
}

fn pocket_sets(grid: &Grid, on_plate: bool, max_list: usize) -> PocketSets {
    let bu = void_pass(grid, true, !on_plate, true);
    let td = void_pass(grid, false, true, !on_plate);
    let mut bu_uf = bu.uf;
    let px_area = grid.px_area();
    let vox_vol = px_area * grid.layer;
    let min_area_px = (0.5 / px_area).ceil() as u32;

    // geschlossene Hohlräume (bottom-up, nach Abschluss nicht belüftet)
    let mut closed: BTreeMap<u32, Acc> = BTreeMap::new();
    for k in 0..grid.layers.len() {
        for (c, &node) in bu.nodes_per_layer[k].iter().enumerate() {
            let r = bu_uf.find(node);
            if !bu_uf.vented[r as usize] {
                let a = bu.labels_area[k][c];
                let s = bu.labels_sum[k][c];
                closed.entry(r).or_default().add(k, a, [s[0] / a as f64, s[1] / a as f64], c as u32);
            }
        }
    }
    let is_closed = |uf: &mut components::UnionFind, k: usize, c: u32| {
        let r = uf.find(bu.nodes_per_layer[k][c as usize]);
        !uf.vented[r as usize]
    };

    let mut cups: BTreeMap<u32, Acc> = BTreeMap::new();
    let mut pocket_area_layer = vec![0u32; grid.layers.len()];
    for e in &bu.events {
        let r = bu_uf.find(e.node);
        cups.entry(r).or_default().add(e.layer, e.area_px, e.centroid_px, e.label);
        pocket_area_layer[e.layer] += e.area_px;
    }
    let mut td_uf = td.uf;
    let mut traps: BTreeMap<u32, Acc> = BTreeMap::new();
    for e in &td.events {
        if is_closed(&mut bu_uf, e.layer, e.label) {
            continue;
        }
        let r = td_uf.find(e.node);
        traps.entry(r).or_default().add(e.layer, e.area_px, e.centroid_px, e.label);
    }

    let to_pockets = |map: BTreeMap<u32, Acc>, closed_flag: &dyn Fn(u32) -> bool| -> Vec<(Pocket, Acc)> {
        let mut v: Vec<(Pocket, Acc)> = map
            .into_iter()
            .filter(|(_, a)| a.max_area >= min_area_px)
            .map(|(r, a)| {
                let p = Pocket {
                    z_from_mm: grid.z_bottom(a.k0),
                    z_to_mm: grid.z_bottom(a.k1 + 1),
                    max_area_mm2: a.max_area as f32 * px_area,
                    volume_mm3: a.vol as f32 * vox_vol,
                    centroid_mm: grid.center(a.cent[0] as f32, a.cent[1] as f32),
                    becomes_closed: closed_flag(r),
                };
                (p, a)
            })
            .collect();
        v.sort_by(|a, b| b.0.volume_mm3.total_cmp(&a.0.volume_mm3));
        v.truncate(max_list);
        v
    };
    let closed_roots: Vec<u32> = closed.keys().copied().collect();
    PocketSets {
        suction_cups: to_pockets(cups, &|r| closed_roots.contains(&r)),
        resin_traps: to_pockets(traps, &|_| false),
        closed_cavities: to_pockets(closed, &|_| true),
        pocket_area_layer,
    }
}

#[derive(Default)]
struct Acc {
    k0: usize,
    k1: usize,
    max_area: u32,
    vol: u64,
    cent: [f64; 2],
    init: bool,
    /// Leerraum-Komponenten (Label je Schicht, wie [`label`] mit Wert 0) der untersten bzw.
    /// obersten Schicht
    lo: Vec<u32>,
    hi: Vec<u32>,
}

impl Acc {
    fn add(&mut self, k: usize, area: u32, cent: [f64; 2], label: u32) {
        if !self.init {
            self.k0 = k;
            self.k1 = k;
            self.init = true;
        }
        if k < self.k0 {
            self.k0 = k;
            self.lo.clear();
        }
        if k == self.k0 {
            self.lo.push(label);
        }
        if k > self.k1 {
            self.k1 = k;
            self.hi.clear();
        }
        if k == self.k1 {
            self.hi.push(label);
        }
        self.vol += area as u64;
        if area > self.max_area {
            self.max_area = area;
            self.cent = cent;
        }
    }
}

/// Art einer Mulde (wie die Listen in [`Analysis`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PocketKind {
    SuctionCup,
    ResinTrap,
    ClosedCavity,
}

/// Mulde mit Orten zum Bohren (Analyse-Rahmen, mm): Leerraum-Punkte ihrer plattennächsten
/// (`bottom`) und plattenfernsten Schicht (`top`, in Drucklage hängend die tiefste Stelle).
/// Der erste Punkt liegt jeweils der Mitte der Schicht am nächsten, die übrigen verteilt.
#[derive(Clone, Debug)]
pub struct PocketSite {
    pub kind: PocketKind,
    /// Index in der zugehörigen Liste von [`Analysis`] (gleiche Reihenfolge)
    pub index: usize,
    pub pocket: Pocket,
    pub bottom: Vec<[f32; 3]>,
    pub top: Vec<[f32; 3]>,
}

/// Mulden eines Modells im Analyse-Rahmen (`m` wie [`analyze_oriented`]) mit Orten zum Bohren –
/// gleiches Raster und gleiche Listen wie [`analyze_oriented`] mit `p`.
pub fn pocket_sites(m: &Mesh, p: &AnalysisParams) -> Vec<PocketSite> {
    let (voxel, layer) = grid_steps(m.bounds().size(), p);
    let grid = rasterize(m, voxel, layer, 2);
    let sets = pocket_sets(&grid, p.on_plate, p.max_list);
    let mut out = Vec::new();
    let lists = [
        (PocketKind::SuctionCup, sets.suction_cups),
        (PocketKind::ResinTrap, sets.resin_traps),
        (PocketKind::ClosedCavity, sets.closed_cavities),
    ];
    for (kind, list) in lists {
        for (index, (pocket, acc)) in list.into_iter().enumerate() {
            let bottom = site_points(&grid, acc.k0, &acc.lo);
            let top = site_points(&grid, acc.k1, &acc.hi);
            out.push(PocketSite { kind, index, pocket, bottom, top });
        }
    }
    out
}

/// Bis zu 8 Leerraum-Punkte der Komponenten `labels` in Schicht `k` (Pixelmitte, Schichtmitte):
/// zuerst der dem Schwerpunkt nächste, dann jeweils der von allen bisherigen entfernteste.
fn site_points(g: &Grid, k: usize, labels: &[u32]) -> Vec<[f32; 3]> {
    let lab = label(&g.layers[k], g.w, g.h, 0, false);
    let pix: Vec<(f32, f32)> = (0..g.w * g.h)
        .filter(|&i| lab.label[i] != u32::MAX && labels.contains(&lab.label[i]))
        .map(|i| ((i % g.w) as f32, (i / g.w) as f32))
        .collect();
    if pix.is_empty() {
        return Vec::new();
    }
    let n = pix.len() as f32;
    let (cx, cy) = pix.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
    let d2 = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
    let first = pix.iter().copied().min_by(|a, b| d2(*a, (cx, cy)).total_cmp(&d2(*b, (cx, cy)))).unwrap();
    let mut chosen = vec![first];
    let mut dist: Vec<f32> = pix.iter().map(|p| d2(*p, first)).collect();
    while chosen.len() < 8 {
        let (i, &d) = dist.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        if d < 4.0 {
            break; // höchstens 2 Pixel weiter: nichts Neues
        }
        chosen.push(pix[i]);
        for (j, p) in pix.iter().enumerate() {
            dist[j] = dist[j].min(d2(*p, pix[i]));
        }
    }
    let z = (k as f32 + 0.5) * g.layer;
    chosen.into_iter().map(|(x, y)| { let c = g.center(x, y); [c[0], c[1], z] }).collect()
}

/// Maske der Flächen, die Stützen brauchen (nach unten zeigend, flacher als `critical`).
pub fn overhang_mask(m: &Mesh, critical_deg: f32, on_plate: bool, layer: f32) -> Vec<bool> {
    let cos_crit = critical_deg.to_radians().cos();
    let zmin = m.bounds().min[2];
    (0..m.faces.len())
        .map(|i| {
            let n = m.normal(i);
            // Neigung zur Horizontalen < critical  ⇔  -nz > cos(critical)
            if -n.z <= cos_crit {
                return false;
            }
            if on_plate {
                let zmax = m.tri(i).iter().map(|v| v.z).fold(f32::NEG_INFINITY, f32::max);
                if zmax - zmin < layer * 0.5 {
                    return false;
                }
            }
            true
        })
        .collect()
}

fn overhang_stats(m: &Mesh, crit: f32, on_plate: bool, layer: f32, cos_mask: &[bool]) -> Overhang {
    let mask = overhang_mask(m, crit, on_plate, layer);
    let flat = overhang_mask(m, 5.0, on_plate, layer);
    let mut o = Overhang { critical_angle_deg: crit, ..Default::default() };
    for i in 0..m.faces.len() {
        if mask[i] {
            let a = m.face_area(i);
            o.area_mm2 += a;
            if cos_mask.get(i).copied().unwrap_or(false) {
                o.cosmetic_area_mm2 += a;
            }
        }
        if flat[i] {
            o.flat_down_area_mm2 += m.face_area(i);
        }
    }
    o
}

/// Inseln: feste Komponenten einer Schicht ohne Überlappung mit der Schicht darunter.
pub fn islands(g: &Grid, on_plate: bool) -> Vec<Island> {
    let mut out = Vec::new();
    for k in 0..g.layers.len() {
        let cur = &g.layers[k];
        if !cur.contains(&1) {
            continue;
        }
        let lab = label(cur, g.w, g.h, 1, true);
        let mut supported = vec![false; lab.count];
        if k == 0 {
            supported.iter_mut().for_each(|s| *s = on_plate);
        } else {
            let prev = &g.layers[k - 1];
            for i in 0..g.w * g.h {
                let l = lab.label[i];
                if l != u32::MAX && prev[i] == 1 {
                    supported[l as usize] = true;
                }
            }
        }
        if supported.iter().all(|&s| s) {
            continue;
        }
        // Anker: Pixel der Komponente, das dem Zentroid am nächsten liegt
        let mut best = vec![(f64::INFINITY, 0usize); lab.count];
        for i in 0..g.w * g.h {
            let l = lab.label[i];
            if l == u32::MAX || supported[l as usize] {
                continue;
            }
            let (s, a) = (lab.sum[l as usize], lab.area[l as usize] as f64);
            let (cx, cy) = (s[0] / a, s[1] / a);
            let (x, y) = ((i % g.w) as f64, (i / g.w) as f64);
            let d = (x - cx).powi(2) + (y - cy).powi(2);
            if d < best[l as usize].0 {
                best[l as usize] = (d, i);
            }
        }
        for c in 0..lab.count {
            if supported[c] {
                continue;
            }
            let (s, a) = (lab.sum[c], lab.area[c] as f64);
            let i = best[c].1;
            out.push(Island {
                layer: k,
                z_mm: g.z_bottom(k),
                area_mm2: lab.area[c] as f32 * g.px_area(),
                centroid_mm: g.center((s[0] / a) as f32, (s[1] / a) as f32),
                anchor_mm: g.center((i % g.w) as f32, (i / g.w) as f32),
            });
        }
    }
    out
}

fn cross_section_stats(areas: &[f32], pockets_px: &[u32], px_area: f32, layer: f32) -> CrossSection {
    let mut c = CrossSection::default();
    if areas.is_empty() {
        return c;
    }
    for (k, &a) in areas.iter().enumerate() {
        if a > c.max_area_mm2 {
            c.max_area_mm2 = a;
            c.max_area_z_mm = k as f32 * layer;
        }
        let peel = a + pockets_px[k] as f32 * px_area;
        if peel > c.max_peel_area_mm2 {
            c.max_peel_area_mm2 = peel;
            c.max_peel_z_mm = k as f32 * layer;
        }
        if k > 0 {
            c.max_jump_mm2 = c.max_jump_mm2.max((a - areas[k - 1]).abs());
        }
    }
    c.mean_area_mm2 = areas.iter().sum::<f32>() / areas.len() as f32;
    let chunk = areas.len().div_ceil(48);
    c.profile = areas
        .chunks(chunk)
        .enumerate()
        .map(|(i, ch)| [(i * chunk) as f32 * layer, ch.iter().cloned().fold(0.0, f32::max)])
        .collect();
    c
}

fn warnings(a: &Analysis) -> Vec<String> {
    let mut w = Vec::new();
    let real_islands = a.islands.count;
    if real_islands > 0 {
        w.push(format!(
            "{} Insel(n) ohne Verbindung nach unten ({:.1} mm²) – brauchen Stützen",
            real_islands, a.islands.total_area_mm2
        ));
    }
    for c in &a.suction_cups {
        w.push(format!(
            "Saugnapf z={:.1}–{:.1} mm, bis {:.0} mm² an der FEP{} – Belüftungsloch oder andere Orientierung",
            c.z_from_mm,
            c.z_to_mm,
            c.max_area_mm2,
            if c.becomes_closed { " (wird zum geschlossenen Hohlraum)" } else { "" }
        ));
    }
    for c in &a.closed_cavities {
        w.push(format!(
            "Geschlossener Hohlraum {:.0} mm³ (z={:.1}–{:.1}) – Harz eingeschlossen, Ablauflöcher vorsehen",
            c.volume_mm3, c.z_from_mm, c.z_to_mm
        ));
    }
    for t in &a.resin_traps {
        w.push(format!(
            "Harzfalle {:.0} mm³ (z={:.1}–{:.1}) – Harz läuft beim Heben nicht ab",
            t.volume_mm3, t.z_from_mm, t.z_to_mm
        ));
    }
    if a.overhang.cosmetic_area_mm2 > 1.0 {
        w.push(format!(
            "{:.0} mm² stützpflichtige Fläche liegt auf Sichtflächen → Narben",
            a.overhang.cosmetic_area_mm2
        ));
    }
    w
}

#[cfg(test)]
mod tests;
