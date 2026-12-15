//! Orientierungssuche in zwei Stufen:
//! 1. Viele Kandidaten (Fibonacci-Kugel + Flächennormalen großer Flächen + Kippvarianten)
//!    nur mit Dreiecks-Kennzahlen (billig).
//! 2. Die besten `3·n` bekommen die volle Raster-Analyse (Inseln, Saugnäpfe, Querschnitt …)
//!    auf grobem Raster. Score = gewichtete, normierte Summe (kleiner = besser).

use analyze::{Analysis, AnalysisParams, Cosmetic, overhang_mask};
use meshkit::{Mesh, V3, rotation_to_deg};
use nalgebra::{Rotation3, Unit};
use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Constraints {
    pub cosmetic: Cosmetic,
    /// Maximale Bauhöhe in mm (Drucker: 220).
    pub max_height_mm: Option<f32>,
    /// Max. Grundfläche (Plattform X/Y), Standard Saturn 4 Ultra 16K.
    pub plate_mm: [f32; 2],
    pub critical_angle_deg: f32,
    /// Direkt auf die Plattform (ohne Stützen) statt angehoben auf Stützen.
    pub on_plate: bool,
    /// Kippwinkel gegenüber der Plattform mindestens … (z. B. 15°, damit große Flächen
    /// nicht parallel zur FEP liegen). Nur wirksam, wenn on_plate = false.
    pub min_tilt_deg: f32,
    pub weights: Weights,
    /// Anzahl Kandidaten auf der Kugel (Stufe 1).
    pub samples: usize,
}

impl Default for Constraints {
    fn default() -> Self {
        Self {
            cosmetic: Cosmetic::default(),
            max_height_mm: Some(220.0),
            plate_mm: [211.68, 118.37],
            critical_angle_deg: 40.0,
            on_plate: false,
            min_tilt_deg: 0.0,
            weights: Weights::default(),
            samples: 160,
        }
    }
}

/// Gewichte der Kennzahlen (alle Kennzahlen sind vorher auf ~0..1 normiert).
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Weights {
    pub support_area: f32,
    pub cosmetic_scars: f32,
    pub height: f32,
    pub peel_area: f32,
    pub islands: f32,
    pub suction: f32,
    pub resin_trap: f32,
    pub flat_down: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            support_area: 1.0,
            cosmetic_scars: 3.0,
            height: 0.4,
            peel_area: 1.0,
            islands: 0.6,
            suction: 2.0,
            resin_trap: 1.0,
            flat_down: 0.8,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Scored {
    pub rank: usize,
    pub rotation_deg: [f32; 3],
    /// Modellrichtung (Modellkoordinaten), die nach unten zur Plattform zeigt.
    pub down_dir: [f32; 3],
    pub score: f32,
    pub terms: Terms,
    pub metrics: Metrics,
    pub rationale: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Terms {
    pub support_area: f32,
    pub cosmetic_scars: f32,
    pub height: f32,
    pub peel_area: f32,
    pub islands: f32,
    pub suction: f32,
    pub resin_trap: f32,
    pub flat_down: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Metrics {
    pub height_mm: f32,
    pub overhang_mm2: f32,
    pub cosmetic_overhang_mm2: f32,
    pub flat_down_mm2: f32,
    pub islands: usize,
    pub max_peel_area_mm2: f32,
    pub suction_mm2: f32,
    pub resin_trap_mm3: f32,
    pub closed_cavity_mm3: f32,
    pub fits_plate: bool,
    /// Größter einzelner Saugnapf (mm²), größte Harzfalle und größter geschlossener Hohlraum
    /// (mm³) – danach richtet sich die Stufe wie in der Risikokarte (`RiskThresholds`). Fehlt
    /// in älteren Ergebnissen (0).
    #[serde(default)]
    pub max_suction_mm2: f32,
    #[serde(default)]
    pub max_resin_trap_mm3: f32,
    #[serde(default)]
    pub max_closed_cavity_mm3: f32,
}

/// Rotation, die `down` (Modellkoordinaten) auf -Z abbildet.
pub fn rotation_for_down(down: V3) -> Rotation3<f32> {
    let d = down.normalize();
    let target = -V3::z();
    Rotation3::rotation_between(&d, &target).unwrap_or_else(|| {
        // antiparallel: 180° um X
        Rotation3::from_axis_angle(&Unit::new_normalize(V3::x()), std::f32::consts::PI)
    })
}

fn fibonacci(n: usize) -> Vec<V3> {
    let g = std::f32::consts::PI * (3.0 - 5f32.sqrt());
    (0..n)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
            let r = (1.0 - y * y).sqrt();
            let t = g * i as f32;
            V3::new(r * t.cos(), y, r * t.sin())
        })
        .collect()
}

/// Kandidaten: Fibonacci-Kugel + Normalen der größten Flächencluster (flach auf Plattform)
/// + deren 30°/45°-Kippvarianten.
pub fn candidates(m: &Mesh, samples: usize) -> Vec<V3> {
    let mut c = fibonacci(samples);
    // Flächen-Cluster nach Normalen (grob quantisiert)
    let mut bins: std::collections::HashMap<[i32; 3], (V3, f32)> = Default::default();
    for i in 0..m.faces.len() {
        let n = m.normal(i);
        let key = [(n.x * 8.0).round() as i32, (n.y * 8.0).round() as i32, (n.z * 8.0).round() as i32];
        let a = m.face_area(i);
        let e = bins.entry(key).or_insert((V3::zeros(), 0.0));
        e.0 += n * a;
        e.1 += a;
    }
    let mut top: Vec<(V3, f32)> = bins.into_values().filter(|(v, _)| v.norm() > 0.0).collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (n, _) in top.iter().take(6) {
        let n = n.normalize();
        c.push(n);
        let (u, _) = ortho(n);
        for deg in [30.0f32, 45.0] {
            let r = Rotation3::from_axis_angle(&Unit::new_normalize(u), deg.to_radians());
            c.push(r * n);
            c.push(r.inverse() * n);
        }
    }
    // Standard-Achsen exakt
    for d in [V3::x(), -V3::x(), V3::y(), -V3::y(), V3::z(), -V3::z()] {
        c.push(d);
    }
    c
}

fn ortho(n: V3) -> (V3, V3) {
    let h = if n.z.abs() < 0.9 { V3::z() } else { V3::x() };
    let u = h.cross(&n).normalize();
    (u, n.cross(&u))
}

struct Cheap {
    down: V3,
    rot: [f32; 3],
    height: f32,
    overhang: f32,
    cosmetic: f32,
    flat: f32,
    fits: bool,
}

fn cheap_eval(model: &Mesh, cos_mask: &[bool], down: V3, c: &Constraints) -> Cheap {
    let r = rotation_for_down(down);
    let rot = rotation_to_deg(&r);
    let (m, _) = model.oriented(rot);
    let b = m.bounds().size();
    let mask = overhang_mask(&m, c.critical_angle_deg, c.on_plate, 0.05);
    let flat = overhang_mask(&m, 5.0, c.on_plate, 0.05);
    let (mut o, mut co, mut fl) = (0.0, 0.0, 0.0);
    for i in 0..m.faces.len() {
        if mask[i] {
            let a = m.face_area(i);
            o += a;
            if cos_mask[i] {
                co += a;
            }
        }
        if flat[i] {
            fl += m.face_area(i);
        }
    }
    let fits = (b[0] <= c.plate_mm[0] && b[1] <= c.plate_mm[1])
        || (b[1] <= c.plate_mm[0] && b[0] <= c.plate_mm[1]);
    Cheap { down, rot, height: b[2], overhang: o, cosmetic: co, flat: fl, fits }
}

/// Liefert die besten `n` Orientierungen (absteigend gut), deutlich verschieden (≥ 12°).
pub fn suggest(model: &Mesh, n: usize, c: &Constraints) -> Vec<Scored> {
    let cos_mask = c.cosmetic.mask(model);
    let total_area = model.surface_area().max(1e-6);
    let cos_area: f32 = (0..model.faces.len())
        .filter(|&i| cos_mask[i])
        .map(|i| model.face_area(i))
        .sum::<f32>()
        .max(1e-6);
    let size = model.bounds().size();
    let diag = (size[0].powi(2) + size[1].powi(2) + size[2].powi(2)).sqrt();

    let cands = candidates(model, c.samples);
    let mut cheap: Vec<Cheap> = cands
        .par_iter()
        .map(|&d| cheap_eval(model, &cos_mask, d, c))
        .filter(|e| e.fits && c.max_height_mm.is_none_or(|h| e.height <= h))
        .filter(|e| c.on_plate || tilt_ok(e.down, model, c.min_tilt_deg))
        .collect();
    let w = &c.weights;
    let cheap_score = |e: &Cheap| {
        w.support_area * e.overhang / total_area
            + w.cosmetic_scars * e.cosmetic / cos_area
            + w.height * e.height / diag
            + w.flat_down * e.flat / total_area
    };
    cheap.sort_by(|a, b| cheap_score(a).total_cmp(&cheap_score(b)));
    let shortlist: Vec<&Cheap> = dedupe(cheap.iter().collect(), 8.0, (n * 3).max(6));

    let voxel = (diag / 90.0).clamp(0.2, 2.0);
    let p = AnalysisParams {
        voxel_mm: Some(voxel),
        layer_mm: Some(voxel),
        critical_angle_deg: c.critical_angle_deg,
        on_plate: c.on_plate,
        max_list: 5,
    };
    let full: Vec<(&Cheap, Analysis)> = shortlist
        .par_iter()
        .map(|e| (*e, analyze::analyze(model, e.rot, &p, &c.cosmetic)))
        .collect();
    let max_peel = full
        .iter()
        .map(|(_, a)| a.cross_section.max_peel_area_mm2)
        .fold(1e-6, f32::max);
    let vol = model.volume().abs().max(1e-6);

    let mut scored: Vec<Scored> = full
        .into_iter()
        .map(|(e, a)| {
            let suction: f32 = a.suction_cups.iter().map(|s| s.max_area_mm2).sum::<f32>() + 0.0;
            let trap: f32 = a.resin_traps.iter().map(|s| s.volume_mm3).sum::<f32>() + 0.0;
            let cav: f32 = a.closed_cavities.iter().map(|s| s.volume_mm3).sum::<f32>() + 0.0;
            let t = Terms {
                support_area: w.support_area * e.overhang / total_area,
                cosmetic_scars: w.cosmetic_scars * e.cosmetic / cos_area,
                height: w.height * e.height / diag,
                peel_area: w.peel_area * a.cross_section.max_peel_area_mm2 / max_peel,
                islands: w.islands * (a.islands.count as f32).ln_1p() / 3.0,
                suction: w.suction * (suction / (size[0] * size[1]).max(1e-6)).min(1.0),
                resin_trap: w.resin_trap * (trap / vol).min(1.0),
                flat_down: w.flat_down * e.flat / total_area,
            };
            let score = t.support_area
                + t.cosmetic_scars
                + t.height
                + t.peel_area
                + t.islands
                + t.suction
                + t.resin_trap
                + t.flat_down;
            let m = Metrics {
                height_mm: e.height,
                overhang_mm2: e.overhang,
                cosmetic_overhang_mm2: e.cosmetic,
                flat_down_mm2: e.flat,
                islands: a.islands.count,
                max_peel_area_mm2: a.cross_section.max_peel_area_mm2,
                suction_mm2: suction,
                resin_trap_mm3: trap,
                closed_cavity_mm3: cav,
                fits_plate: e.fits,
                max_suction_mm2: a.suction_cups.iter().map(|s| s.max_area_mm2).fold(0.0, f32::max),
                max_resin_trap_mm3: a.resin_traps.iter().map(|s| s.volume_mm3).fold(0.0, f32::max),
                max_closed_cavity_mm3: a.closed_cavities.iter().map(|s| s.volume_mm3).fold(0.0, f32::max),
            };
            Scored {
                rank: 0,
                rotation_deg: e.rot,
                down_dir: [e.down.x, e.down.y, e.down.z],
                score,
                rationale: rationale(&m, &t),
                terms: t,
                metrics: m,
            }
        })
        .collect();
    scored.sort_by(|a, b| a.score.total_cmp(&b.score));
    let mut out = Vec::new();
    for s in scored {
        let d = V3::from(s.down_dir);
        if out.iter().all(|o: &Scored| V3::from(o.down_dir).angle(&d).to_degrees() >= 12.0) {
            out.push(s);
        }
        if out.len() == n {
            break;
        }
    }
    for (i, s) in out.iter_mut().enumerate() {
        s.rank = i + 1;
    }
    out
}

fn tilt_ok(down: V3, model: &Mesh, min_tilt: f32) -> bool {
    if min_tilt <= 0.0 {
        return true;
    }
    // Wie stark ist die größte ebene Fläche gegenüber der Plattform gekippt?
    let r = rotation_for_down(down);
    let mut best = (0.0f32, V3::z());
    let mut bins: std::collections::HashMap<[i32; 3], (V3, f32)> = Default::default();
    for i in 0..model.faces.len() {
        let n = model.normal(i);
        let key = [(n.x * 20.0).round() as i32, (n.y * 20.0).round() as i32, (n.z * 20.0).round() as i32];
        let e = bins.entry(key).or_insert((n, 0.0));
        e.1 += model.face_area(i);
        if e.1 > best.0 {
            best = (e.1, e.0);
        }
    }
    let n = r * best.1;
    let tilt = n.z.abs().clamp(-1.0, 1.0).acos().to_degrees(); // 0° = parallel zur Plattform
    tilt >= min_tilt
}

fn dedupe(v: Vec<&Cheap>, min_deg: f32, max: usize) -> Vec<&Cheap> {
    let mut out: Vec<&Cheap> = Vec::new();
    for e in v {
        if out.iter().all(|o| o.down.angle(&e.down).to_degrees() >= min_deg) {
            out.push(e);
        }
        if out.len() >= max {
            break;
        }
    }
    out
}

fn rationale(m: &Metrics, t: &Terms) -> String {
    let mut parts = vec![
        format!("Höhe {:.0} mm", m.height_mm),
        format!("stützpflichtig {:.0} mm²", m.overhang_mm2),
        format!("Inseln {}", m.islands),
        format!("max. Abzugsfläche {:.0} mm²", m.max_peel_area_mm2),
    ];
    if m.cosmetic_overhang_mm2 > 0.5 {
        parts.push(format!("Narben auf Sichtfläche {:.0} mm²", m.cosmetic_overhang_mm2));
    }
    if m.suction_mm2 > 0.5 {
        parts.push(format!("Saugnapf {:.0} mm²", m.suction_mm2));
    }
    if m.resin_trap_mm3 > 0.5 {
        parts.push(format!("Harzfalle {:.0} mm³", m.resin_trap_mm3));
    }
    if m.closed_cavity_mm3 > 0.5 {
        parts.push(format!("geschl. Hohlraum {:.0} mm³ (orientierungsunabhängig)", m.closed_cavity_mm3));
    }
    let terms = [
        ("Stützfläche", t.support_area),
        ("Sichtflächen", t.cosmetic_scars),
        ("Höhe", t.height),
        ("Abzugskraft", t.peel_area),
        ("Inseln", t.islands),
        ("Saugnapf", t.suction),
        ("Harzfalle", t.resin_trap),
        ("Flächen ∥ FEP", t.flat_down),
    ];
    let worst = terms.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    parts.push(format!("größter Strafterm: {}", worst.0));
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use testmodels as tm;

    #[test]
    fn rotation_for_down_maps_to_minus_z() {
        for d in [V3::x(), V3::new(0.3, -0.5, 0.8), -V3::z(), V3::z()] {
            let r = rotation_for_down(d);
            let v = r * d.normalize();
            assert!((v - (-V3::z())).norm() < 1e-4, "{d:?} -> {v:?}");
            // Euler-Rundreise muss dieselbe Abbildung ergeben
            let r2 = meshkit::rotation_from_deg(rotation_to_deg(&r));
            assert!(((r2 * d.normalize()) - (-V3::z())).norm() < 2e-3);
        }
    }

    #[test]
    fn cup_avoids_suction_orientation() {
        let s = suggest(&tm::cup(), 3, &Constraints::default());
        assert_eq!(s.len(), 3);
        let best = &s[0];
        assert!(best.metrics.suction_mm2 < 50.0, "{:#?}", best);
    }

    #[test]
    fn cosmetic_face_is_kept_away_from_supports() {
        // Sichtfläche = Oberseite (+Z) des Überhangteils → darf nicht nach unten zeigen
        let c = Constraints {
            cosmetic: Cosmetic { cones: vec![analyze::NormalCone { dir: [0.0, 0.0, 1.0], angle_deg: 10.0 }], faces: vec![] },
            ..Default::default()
        };
        let s = suggest(&tm::overhang(), 3, &c);
        assert!(s[0].metrics.cosmetic_overhang_mm2 < 1.0, "{:#?}", s[0]);
    }
}
