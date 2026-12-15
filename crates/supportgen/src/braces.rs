//! Querstreben und Maße nach Länge (Konzept Stützen v2, B4) – letzter Schritt nach jeder
//! Erzeugung bzw. Änderung ([`finalize`]):
//!
//! 1. **Querstreben** zwischen langen Stützen (Länge > `brace_min_length_mm`), sparsam – so
//!    wenig Harz und Entfernarbeit wie möglich, aber jede Stütze höchstens ~16 mm frei:
//!    - **Knoten und Hänger:** längste Stützen zuerst; eine Stütze, die höchstens
//!      [`DENSE_MM`] neben einem Knoten steht, wird kein eigener Knoten, sondern **Hänger**
//!      (dichte Felder: etwa jede zweite bis dritte Stütze ist Knoten).
//!    - **Knoten** verbindet je Gruppe ein minimaler Spannbaum über Kanten von
//!      [`BRACE_NEIGHBOR_MM`] (im Mittel ein Partner je Knoten), dazu je Gruppe
//!      ⌈Knoten / [`CROSS_EVERY`]⌉ Querkanten quer zu den Baumkanten (siehe dort).
//!    - **Zickzack** je Kante: pro Feld von [`BRACE_PITCH_MM`] eine Diagonale, abwechselnd
//!      a→b und b→a (Warren-Fachwerk; die Schäfte sind die Gurte, bei ≤ 8 mm Abstand ≥ 45° steil,
//!      also selbsttragend). Je Schaft ein Knoten alle 16 mm. Keine waagrechten Streben: das
//!      Zickzack ist mit den Schäften schon ein Dreiecksverband; eine Waagrechte wäre eine
//!      freitragende Brücke (Überhang je Schicht) und kostet Harz, ohne die Knotenabstände zu
//!      verkürzen.
//!    - **Hänger:** am nächsten Knoten (2–8 mm) mit einer ansteigenden Diagonale in jedem
//!      zweiten Feld (Knoten am Hänger alle 16 mm); ohne Knoten in Reichweite → Schaft nach λ.
//!    - Knoten liegen auf einem gemeinsamen Höhenraster ab der Raft-Oberkante. Eine Strebe, die
//!      dem Modell näher als [`BRACE_CLEARANCE_MM`] kommt (Modellraster), entfällt. Streben sind
//!      nicht editierbar: sie entstehen bei jeder Änderung neu und verweisen nur auf die
//!      (stabilen) Stützen-IDs.
//! 2. **Schaft nach Länge:** Schlankheit λ = L_eff / Schaft-Ø ≤ `slenderness_max`; L_eff = größte
//!    freie Länge zwischen Landung, Strebenknoten und Kontakt. Schaft-Ø = max(bisher,
//!    L_eff / λ_max) – wächst nur (eine von Hand gesetzte größere Dicke bleibt, kleiner als die
//!    Regel wird nie gedruckt); `generate` beginnt mit dem Preset-Schaft.
//! 3. **Fuß:** `base_diameter_mm` = [`foot_diameter`] (≥ 2,2 · Schaft, ≥ 2,0 mm) – die Geometrie
//!    erzwingt das ohnehin, die Daten zeigen damit, was gedruckt wird.
//!
//! Richtwert Anzahl: Kanten ≈ Knoten + Hänger (≈ lange Stützen), Streben je Kante ≈ Felder
//! (Knoten) bzw. Felder/2 (Hänger) → bei dichten Feldern ≈ 0,6–0,7 × lange Stützen × Felder.

use crate::geometry::foot_diameter;
use crate::model::{Brace, Support, SupportSet};
use crate::SupportParams;
use analyze::raster::Grid;
use meshkit::V3;
use std::collections::HashMap;

/// Höhe eines Streben-Felds (mm): alle 8 mm ein Knoten je Schaft (Konzept B4).
pub const BRACE_PITCH_MM: f32 = 8.0;
/// XY-Abstand verstrebter Nachbarn (mm): näher → Streben zu flach/kurz zum Drucken, weiter →
/// Strebe flacher als 45° bzw. selbst lang und dünn (Konzept B4).
pub const BRACE_NEIGHBOR_MM: [f32; 2] = [2.0, 8.0];
/// Stützen höchstens so weit neben einem Knoten (mm) werden Hänger statt eigener Knoten.
pub const DENSE_MM: f32 = 3.0;
/// Je angefangene 10 Knoten einer Gruppe eine Querkante zusätzlich zum Spannbaum: Ein Baum
/// kann eine einzige Linie sein (ebener Verband, quer dazu frei). Eine Querkante – Richtung
/// ≥ 45° gegen alle Baumkanten an beiden Enden, Mitten ≥ [`CROSS_SPREAD_MM`] auseinander – etwa
/// alle 10 Knoten (≈ 40 mm in dichten Feldern) bindet die Gruppe flächig, kostet aber nur ~10 %
/// mehr Streben.
pub const CROSS_EVERY: usize = 10;
const CROSS_SPREAD_MM: f32 = 15.0;
const CROSS_COS_MAX: f32 = std::f32::consts::FRAC_1_SQRT_2 + 1e-4;
/// Mindestabstand einer Strebe zum Modell (mm, zusätzlich zum Streben-Radius).
pub const BRACE_CLEARANCE_MM: f32 = 0.5;
/// Unterster Strebenknoten über der Landung auf dem Raft (Fuß 1 mm + Luft).
const FOOT_CLEAR_MM: f32 = 1.5;

/// Streben-Ø: 70 % des Preset-Schafts, mindestens 0,5 mm (druckbar).
pub fn brace_diameter(p: &SupportParams) -> f32 {
    (0.7 * p.shaft_diameter_mm).max(0.5)
}

/// Größte freie Länge (mm) je Stütze – zwischen Landung, Strebenknoten und Kontakt –, in der
/// Reihenfolge von `set.supports`. Gleiche Messung für Erzeugung und Risikokarte.
pub fn free_lengths(set: &SupportSet) -> Vec<f32> {
    let mut nodes: HashMap<u32, Vec<f32>> = HashMap::new();
    for b in &set.braces {
        nodes.entry(b.a).or_default().push(b.z_mm[0]);
        nodes.entry(b.b).or_default().push(b.z_mm[1]);
    }
    set.supports
        .iter()
        .map(|s| {
            let mut zs = vec![s.landing[2], s.contact[2]];
            if let Some(n) = nodes.get(&s.id) {
                zs.extend(n.iter().copied().filter(|z| *z > s.landing[2] && *z < s.contact[2]));
            }
            zs.sort_by(f32::total_cmp);
            zs.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max)
        })
        .collect()
}

/// Schaft-Ø, bei dem `l_eff / Ø ≤ lambda_max` (auf 0,05 mm aufgerundet).
pub fn shaft_for_length(l_eff: f32, lambda_max: f32) -> f32 {
    let lambda_max = lambda_max.max(1.0);
    let mut d = (l_eff / lambda_max / 0.05).ceil() * 0.05;
    if l_eff / d.max(1e-6) > lambda_max {
        d += 0.05;
    }
    d
}

/// Streben neu erzeugen, Schäfte nach Länge und Füße nachziehen (siehe Moduldoku).
/// `grid`: Modellraster im Analyse-Rahmen (Kollisionsprüfung der Streben). Idempotent.
pub fn finalize(set: &mut SupportSet, grid: &Grid) {
    set.braces = build_braces(set, grid);
    let lambda_max = set.params.slenderness_max;
    let l_eff = free_lengths(set);
    for (s, l) in set.supports.iter_mut().zip(l_eff) {
        let need = shaft_for_length(l, lambda_max);
        if need > s.shaft_diameter_mm {
            s.shaft_diameter_mm = need;
        }
        if !s.on_model {
            let f = foot_diameter(s);
            if f > s.base_diameter_mm {
                s.base_diameter_mm = f;
            }
        }
    }
}

/// Höhenbereich des Schafts, in dem Strebenknoten liegen dürfen (Analyse-Rahmen).
fn shaft_range(p: &SupportParams, s: &Support) -> (f32, f32) {
    let lo = if s.on_model { s.landing[2] + p.tip_length_mm + 0.5 } else { s.landing[2] + FOOT_CLEAR_MM };
    (lo, s.contact[2] - p.tip_length_mm - 0.5)
}

fn xy(s: &Support) -> nalgebra::Vector2<f32> {
    nalgebra::Vector2::new(s.contact[0], s.contact[1])
}

fn find(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x];
    }
    x
}

/// Querstreben (deterministisch; Schema siehe Moduldoku).
pub fn build_braces(set: &SupportSet, grid: &Grid) -> Vec<Brace> {
    let p = &set.params;
    let [d_min, d_max] = BRACE_NEIGHBOR_MM;
    let mut long: Vec<&Support> = set.supports.iter().filter(|s| s.length_mm() > p.brace_min_length_mm).collect();
    long.sort_by(|a, b| b.length_mm().total_cmp(&a.length_mm()).then(a.id.cmp(&b.id)));

    // Knoten (längste zuerst) und Hänger
    let mut nodes: Vec<&Support> = Vec::new();
    let mut hangers: Vec<&Support> = Vec::new();
    for s in long {
        if nodes.iter().any(|n| (xy(n) - xy(s)).norm() <= DENSE_MM) {
            hangers.push(s);
        } else {
            nodes.push(s);
        }
    }

    // Kandidatenkanten zwischen Knoten (2–8 mm), kürzeste zuerst
    let mut by_x: Vec<usize> = (0..nodes.len()).collect();
    by_x.sort_by(|&a, &b| nodes[a].contact[0].total_cmp(&nodes[b].contact[0]).then(nodes[a].id.cmp(&nodes[b].id)));
    let mut cand: Vec<(f32, usize, usize)> = Vec::new();
    for (k, &i) in by_x.iter().enumerate() {
        for &j in &by_x[k + 1..] {
            if nodes[j].contact[0] - nodes[i].contact[0] > d_max {
                break;
            }
            let d = (xy(nodes[j]) - xy(nodes[i])).norm();
            if (d_min..=d_max).contains(&d) {
                let (a, b) = if nodes[i].id < nodes[j].id { (i, j) } else { (j, i) };
                cand.push((d, a, b));
            }
        }
    }
    cand.sort_by(|x, y| x.0.total_cmp(&y.0).then(nodes[x.1].id.cmp(&nodes[y.1].id)).then(nodes[x.2].id.cmp(&nodes[y.2].id)));

    // minimaler Spannbaum je Gruppe (Kruskal)
    let mut parent: Vec<usize> = (0..nodes.len()).collect();
    let mut tree = vec![false; cand.len()];
    for (e, &(_, a, b)) in cand.iter().enumerate() {
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra != rb {
            parent[ra.max(rb)] = ra.min(rb);
            tree[e] = true;
        }
    }
    let mut edges: Vec<(usize, usize)> = cand.iter().zip(&tree).filter(|(_, t)| **t).map(|(c, _)| (c.1, c.2)).collect();

    // Querkanten je Gruppe
    let dir = |a: usize, b: usize| (xy(nodes[b]) - xy(nodes[a])).normalize();
    let mut size: HashMap<usize, usize> = HashMap::new();
    for i in 0..nodes.len() {
        *size.entry(find(&mut parent, i)).or_default() += 1;
    }
    let mut cross: HashMap<usize, Vec<nalgebra::Vector2<f32>>> = HashMap::new();
    for (e, &(_, a, b)) in cand.iter().enumerate() {
        if tree[e] {
            continue;
        }
        let g = find(&mut parent, a);
        let want = size[&g].div_ceil(CROSS_EVERY);
        let mids = cross.entry(g).or_default();
        if size[&g] < 3 || mids.len() >= want {
            continue;
        }
        let d = dir(a, b);
        let skew = edges
            .iter()
            .filter(|&&(x, y)| x == a || y == a || x == b || y == b)
            .all(|&(x, y)| dir(x, y).dot(&d).abs() <= CROSS_COS_MAX);
        let mid = (xy(nodes[a]) + xy(nodes[b])) * 0.5;
        if skew && mids.iter().all(|m| (m - mid).norm() >= CROSS_SPREAD_MM) {
            mids.push(mid);
            edges.push((a, b));
        }
    }

    let diameter = brace_diameter(p);
    let z0 = -set.raft.lift_mm + FOOT_CLEAR_MM;
    let mut out = Vec::new();
    let push = |a: &Support, b: &Support, z_mm: [f32; 2], out: &mut Vec<Brace>| {
        let pa = V3::new(a.contact[0], a.contact[1], z_mm[0]);
        let pb = V3::new(b.contact[0], b.contact[1], z_mm[1]);
        if !near_model(grid, pa, pb, diameter * 0.5 + BRACE_CLEARANCE_MM) {
            out.push(Brace { a: a.id, b: b.id, z_mm, diameter_mm: diameter });
        }
    };
    // Felder (Index k, Unterkante z_k) im gemeinsamen Schaftbereich von a und b
    let fields = |a: &Support, b: &Support| {
        let (lo_a, hi_a) = shaft_range(p, a);
        let (lo_b, hi_b) = shaft_range(p, b);
        let (lo, hi) = (lo_a.max(lo_b), hi_a.min(hi_b));
        let k0 = ((lo - z0) / BRACE_PITCH_MM - 1e-4).ceil().max(0.0) as i64;
        let k1 = ((hi - z0) / BRACE_PITCH_MM + 1e-4).floor() as i64; // letzte Feld-Oberkante
        (k0..k1).map(|k| (k, z0 + k as f32 * BRACE_PITCH_MM)).collect::<Vec<_>>()
    };

    // Zickzack zwischen Knoten: gerades Feld a→b, ungerades b→a
    edges.sort_by_key(|&(a, b)| (nodes[a].id, nodes[b].id));
    for (a, b) in edges {
        let (a, b) = (nodes[a], nodes[b]);
        for (k, z) in fields(a, b) {
            let z_mm = if k % 2 == 0 { [z, z + BRACE_PITCH_MM] } else { [z + BRACE_PITCH_MM, z] };
            push(a, b, z_mm, &mut out);
        }
    }

    // Hänger: nächster Knoten (2–8 mm), ansteigend Knoten → Hänger in jedem zweiten Feld
    hangers.sort_by_key(|s| s.id);
    for h in hangers {
        let best = nodes
            .iter()
            .map(|n| ((xy(n) - xy(h)).norm(), *n))
            .filter(|(d, _)| (d_min..=d_max).contains(d))
            .min_by(|x, y| x.0.total_cmp(&y.0).then(x.1.id.cmp(&y.1.id)));
        let Some((_, n)) = best else { continue };
        for (_, z) in fields(n, h).into_iter().step_by(2) {
            push(n, h, [z, z + BRACE_PITCH_MM], &mut out);
        }
    }
    out
}

/// Kommt die Strecke `a`–`b` dem Modell (Raster, Analyse-Rahmen) näher als `r`?
pub(crate) fn near_model(g: &Grid, a: V3, b: V3, r: f32) -> bool {
    if a.z.max(b.z) + r < 0.0 || g.layers.is_empty() {
        return false;
    }
    let step = (g.voxel * 0.5).max(0.05);
    let n = ((b - a).norm() / step).ceil().max(1.0) as usize;
    let rp = (r / g.voxel).ceil() as isize + 1;
    let reach = r + g.voxel * 0.5;
    for i in 0..=n {
        let p = a + (b - a) * (i as f32 / n as f32);
        let k1 = ((p.z + r) / g.layer).floor();
        if k1 < 0.0 {
            continue;
        }
        let k0 = ((p.z - r) / g.layer).floor().max(0.0) as usize;
        let k1 = (k1 as usize).min(g.layers.len() - 1);
        let (px, py) = g.to_px(p.x, p.y);
        for k in k0..=k1 {
            let layer = &g.layers[k];
            for y in (py - rp).max(0)..=(py + rp).min(g.h as isize - 1) {
                for x in (px - rp).max(0)..=(px + rp).min(g.w as isize - 1) {
                    let c = g.center(x as f32, y as f32);
                    let (dx, dy) = (c[0] - p.x, c[1] - p.y);
                    if dx * dx + dy * dy <= reach * reach && layer[g.idx(x as usize, y as usize)] == 1 {
                        return true;
                    }
                }
            }
        }
    }
    false
}
