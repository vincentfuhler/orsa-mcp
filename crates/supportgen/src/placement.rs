//! Platzierung der automatischen Stützen (Konzept Stützen v2, B-Kern).
//!
//! Eigene Herleitung, kein Code aus PrusaSlicer/UVtools (AGPL):
//! - **Lokale Minima:** Plateaus (über Kanten mit |Δz| ≤ 0,05 mm verbundene Vertices) ohne
//!   tieferen Nachbarn, nach unten zeigend, kleiner als `spacing_mm` → eine Stütze (`Minimum`).
//!   Große Plateaus sind flache Unterseiten und werden über die Fläche gestützt.
//! - **Abwärts-Kanten:** konvexe, scharfe (≥ 30°) Kanten zwischen zwei nach unten zeigenden
//!   Flächen, flacher als `soft_angle_deg` → Stützen alle 0,8 · `spacing_mm` (`Edge`).
//! - **Flächen:** senkrechte Strahlen auf einem feinen Hex-Raster (½ `spacing_mm`) liefern
//!   Kandidaten mit Bedarf `need(θ)`. Gierige Ausdünnung (Poisson-Disk-Idee, Bridson 2007) mit
//!   lokalem Mindestabstand `r = clamp(s0 / max(√need, 0,33), s0, r_last)`; `r_last` ist der
//!   Abstand, bei dem die Spitzen gerade `min_hold_pct` der projizierten Fläche tragen.
//! - **Spannweite:** wo eine Überhangfläche weiter als die Grün-Schwelle von jedem Halt entfernt
//!   ist (Risikokarte, Distanztransformation je Schicht), kommt eine Stütze dazu.
//! - **Fläche je Spitze:** trägt ein Kontakt mehr projizierte Fläche als die Grün-Schwelle der
//!   Risikokarte, kommt am fernsten Punkt seiner Einzugsfläche eine Stütze dazu (die gierige
//!   Ausdünnung packt schräge Flächen lockerer als ein Hex-Raster).
//! - **Lastnachweis:** q(z) = Σ π/4·d² (Raft-Stützen, Kontakt ≤ z) ÷ Abzugsfläche(z); Defizit →
//!   `Peel`-Stützen (am weitesten von bestehenden Kontakten, erst im Band unter z), dann Spitzen
//!   bis `tip_diameter_max_mm` verstärken. Stützen, die auf dem Modell landen, zählen nicht
//!   (ihre Last geht über das Modell in tiefere Stützen).
//! - **Mindestanzahl je Insel:** 1 (< 1 mm²), 2 (< 4 mm²), sonst 3 – Fläche 1 mm über dem
//!   Inselbeginn; fehlende Stützen per Farthest-Point (nicht kollinear).

use crate::{Ctx, LOCK_RADIUS_MM, Source, SupportParams, SupportReport, SupportSet, risk, try_push};
use analyze::components::label;
use meshkit::{Mesh, V3};
use std::collections::{BTreeMap, HashMap};

/// Abzugsflächen darunter werden im Lastnachweis ignoriert (mm²).
pub(crate) const MIN_PEEL_AREA_MM2: f32 = 0.5;

pub(crate) fn tip_area(d: f32) -> f32 {
    std::f32::consts::FRAC_PI_4 * d * d
}

/// Neigung zur Waagrechten in Grad (0 = flach nach unten); `None` für nicht nach unten zeigende Flächen.
pub(crate) fn down_angle_deg(n: V3) -> Option<f32> {
    (n.z < -1e-4).then(|| (-n.z).clamp(-1.0, 1.0).acos().to_degrees())
}

/// Weicher Bedarf: 1 bis `crit`, linear auf 0 bei `soft` (`soft ≤ crit`: binär).
pub(crate) fn need(theta: f32, crit: f32, soft: f32) -> f32 {
    if soft <= crit {
        return if theta < crit { 1.0 } else { 0.0 };
    }
    ((soft - theta) / (soft - crit)).clamp(0.0, 1.0)
}

/// Räumlicher Hash für Abstandsabfragen (Reihenfolge-unabhängig → deterministisch).
pub(crate) struct Points {
    cell: f32,
    map: HashMap<(i32, i32, i32), Vec<(V3, u32)>>,
}

impl Points {
    pub(crate) fn new(cell: f32) -> Self {
        Self { cell: cell.max(0.1), map: HashMap::new() }
    }

    fn key(&self, p: V3) -> (i32, i32, i32) {
        let c = |x: f32| (x / self.cell).floor() as i32;
        (c(p.x), c(p.y), c(p.z))
    }

    pub(crate) fn insert(&mut self, p: V3, id: u32) {
        let k = self.key(p);
        self.map.entry(k).or_default().push((p, id));
    }

    /// Nächster Punkt bis `max` (Abstand, ID); kleinste ID bei Gleichstand.
    pub(crate) fn nearest(&self, p: V3, max: f32) -> Option<(f32, u32)> {
        let r = (max / self.cell).ceil() as i32;
        let (kx, ky, kz) = self.key(p);
        let mut best: Option<(f32, u32)> = None;
        for dx in -r..=r {
            for dy in -r..=r {
                for dz in -r..=r {
                    let Some(v) = self.map.get(&(kx + dx, ky + dy, kz + dz)) else { continue };
                    for &(q, id) in v {
                        let d = (q - p).norm();
                        if d <= max && best.is_none_or(|(bd, bid)| d < bd || (d == bd && id < bid)) {
                            best = Some((d, id));
                        }
                    }
                }
            }
        }
        best
    }

    /// Liegt ein Punkt näher als `r`?
    fn within(&self, p: V3, r: f32) -> bool {
        self.nearest(p, r).is_some_and(|(d, _)| d < r)
    }
}

/// Kandidat auf einer nach unten zeigenden Fläche (Eintritt eines senkrechten Strahls).
pub(crate) struct Cand {
    pub p: V3,
    pub face: u32,
    pub landing: Option<f32>,
    pub need: f32,
    /// cos θ (Projektion Fläche → XY)
    pub cos_t: f32,
    pub cosmetic: bool,
}

pub(crate) struct Placer {
    pub skipped: usize,
    /// Kontakte und verworfene Kandidaten (halten Abstand wie in v0).
    pts: Points,
    kept: Vec<V3>,
    s0: f32,
    p: SupportParams,
}

impl Placer {
    pub(crate) fn new(set: &SupportSet, p: &SupportParams) -> Self {
        let s0 = p.spacing_mm.max(0.3);
        let mut pts = Points::new(s0);
        let kept: Vec<V3> = set.supports.iter().map(|s| V3::from(s.contact)).collect();
        for k in &kept {
            pts.insert(*k, 0);
        }
        Self { skipped: 0, pts, kept, s0, p: p.clone() }
    }

    fn near_locked(&self, c: V3) -> bool {
        self.kept.iter().any(|k| (k - c).norm() < LOCK_RADIUS_MM)
    }

    fn soft(&self) -> f32 {
        self.p.soft_angle_deg.max(self.p.critical_angle_deg)
    }

    /// Stütze am Oberflächenpunkt `c` (senkrechter Strahl, nächster Eintritt bei `c.z`).
    fn place(&mut self, set: &mut SupportSet, ctx: &Ctx, c: V3, src: Source) -> bool {
        for (dx, dy) in [(0.0, 0.0), (0.02, 0.0), (-0.02, 0.0), (0.0, 0.02), (0.0, -0.02)] {
            let Some((z, landing, face)) = ctx.probe(c.x + dx, c.y + dy, Some(c.z)) else { continue };
            if (z - c.z).abs() > 0.3f32.max(ctx.grid.layer) {
                continue;
            }
            let q = V3::new(c.x + dx, c.y + dy, z);
            self.pts.insert(q, 0);
            if self.p.avoid_cosmetic && ctx.cos[face as usize] {
                self.skipped += 1;
                return false;
            }
            if try_push(set, ctx, q.into(), landing, face, src) {
                return true;
            }
            self.skipped += 1;
            return false;
        }
        false
    }

    /// Lokale tiefste Punkte (kleine Plateaus) → `Minimum`.
    pub(crate) fn minima(&mut self, set: &mut SupportSet, ctx: &Ctx) {
        const TOL: f32 = 0.05;
        let mut w = ctx.m.clone();
        w.weld();
        let n = w.vertices.len();
        let z = |i: usize| w.vertices[i].z;
        let mut nb: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut nz = vec![0.0f32; n];
        let mut area = vec![0.0f32; n];
        for (fi, f) in w.faces.iter().enumerate() {
            let rn = w.raw_normal(fi);
            for k in 0..3 {
                let (a, b) = (f[k] as usize, f[(k + 1) % 3]);
                nb[a].push(b);
                nz[a] += rn.z;
                area[a] += rn.norm();
            }
        }
        for v in &mut nb {
            v.sort_unstable();
            v.dedup();
        }
        // Plateaus per Union-Find
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        for a in 0..n {
            for &b in &nb[a] {
                let b = b as usize;
                if b > a && (z(a) - z(b)).abs() <= TOL {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    if ra != rb {
                        parent[ra.max(rb)] = ra.min(rb);
                    }
                }
            }
        }
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for a in 0..n {
            let r = find(&mut parent, a);
            groups.entry(r).or_default().push(a);
        }
        for (root, comp) in groups {
            let low = *comp.iter().min_by(|&&a, &&b| z(a).total_cmp(&z(b)).then(a.cmp(&b))).unwrap();
            let zmin = z(low);
            let lower_neighbour = comp
                .iter()
                .any(|&a| nb[a].iter().any(|&b| find(&mut parent, b as usize) != root && z(b as usize) < zmin));
            if lower_neighbour {
                continue;
            }
            let (s_nz, s_a): (f32, f32) = comp.iter().fold((0.0, 0.0), |(x, y), &a| (x + nz[a], y + area[a]));
            if s_a <= 0.0 || s_nz / s_a > -0.2 {
                continue; // zeigt nicht nach unten (z. B. Boden einer Mulde)
            }
            let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
            for &a in &comp {
                let v = w.vertices[a];
                lo = [lo[0].min(v.x), lo[1].min(v.y)];
                hi = [hi[0].max(v.x), hi[1].max(v.y)];
            }
            if ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2)).sqrt() > self.s0 {
                continue; // flache Unterseite → Flächenstützen
            }
            let c = w.vertices[low];
            if self.near_locked(c) || self.pts.within(c, 0.3) {
                continue;
            }
            self.place(set, ctx, c, Source::Minimum);
        }
    }

    /// Konvexe, nach unten zeigende Kanten → `Edge` alle 0,8 · s0.
    pub(crate) fn edges(&mut self, set: &mut SupportSet, ctx: &Ctx) {
        let mut w: Mesh = ctx.m.clone();
        w.weld();
        let mut map: BTreeMap<(u32, u32), Vec<usize>> = BTreeMap::new();
        for (fi, f) in w.faces.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (f[k], f[(k + 1) % 3]);
                map.entry((a.min(b), a.max(b))).or_default().push(fi);
            }
        }
        let sharp = 30f32.to_radians().cos();
        let soft = self.soft();
        let s_edge = 0.8 * self.s0;
        for ((a, b), fs) in map {
            if fs.len() != 2 {
                continue;
            }
            let (n1, n2) = (w.normal(fs[0]), w.normal(fs[1]));
            if n1.z > -0.05 || n2.z > -0.05 || n1.dot(&n2) > sharp {
                continue;
            }
            let (pa, pb) = (w.vertices[a as usize], w.vertices[b as usize]);
            let Some(&opp) = w.faces[fs[1]].iter().find(|&&v| v != a && v != b) else { continue };
            if (w.vertices[opp as usize] - pa).dot(&n1) > -1e-5 {
                continue; // konkav: Kehle, keine hängende Kante
            }
            let d = pb - pa;
            let len = d.norm();
            let slope = d.z.abs().atan2((d.x * d.x + d.y * d.y).sqrt()).to_degrees();
            if len < 1e-4 || slope >= soft {
                continue;
            }
            let n = (len / s_edge).ceil().max(1.0) as usize;
            for i in 0..n {
                let c = pa + d * ((i as f32 + 0.5) / n as f32);
                if self.near_locked(c) || self.pts.within(c, 0.5 * s_edge) {
                    continue;
                }
                self.place(set, ctx, c, Source::Edge);
            }
        }
    }

    /// Kandidaten aller nach unten zeigenden Flächen bis `soft_angle_deg + 10°`.
    pub(crate) fn candidates(&self, ctx: &Ctx) -> Vec<Cand> {
        let g = (self.s0 * 0.5).max(0.15);
        let row_h = g * 0.866;
        let b = ctx.m.bounds();
        let (crit, soft) = (self.p.critical_angle_deg, self.soft());
        // symmetrisch einrücken (Rand ≥ 0,2 mm); Zeilen gerade Anzahl, damit auf flachen
        // Unterseiten die erste und letzte gewählte Reihe gleich weit vom Rand liegen
        let axis = |lo: f32, hi: f32, step: f32, even: bool| {
            let w = hi - lo;
            let mut n = (w / step).floor().max(0.0) as usize;
            if even && n % 2 == 1 {
                n -= 1;
            }
            let dec = if even { 2 } else { 1 };
            while n >= dec && (w - n as f32 * step) * 0.5 < 0.2 {
                n -= dec;
            }
            (lo + (w - n as f32 * step) * 0.5, n)
        };
        let (y0, ny) = axis(b.min[1], b.max[1], row_h, true);
        let (x0, nx) = axis(b.min[0], b.max[0], g, false);
        let mut out = Vec::new();
        for j in 0..=ny {
            let y = y0 + j as f32 * row_h;
            let shift = if j % 2 == 1 { g * 0.5 } else { 0.0 };
            for i in 0..=nx {
                let x = x0 + shift + i as f32 * g;
                if x > b.max[0] {
                    continue;
                }
                let hits = ctx.idx.hits(x, y);
                for k in 0..hits.len() {
                    let h = hits[k];
                    let Some(theta) = down_angle_deg(V3::new(0.0, 0.0, h.nz)) else { continue };
                    if theta >= soft + 10.0 {
                        continue;
                    }
                    let landing = (0..k).rev().find(|&j| hits[j].nz > 0.0).map(|j| hits[j].z);
                    out.push(Cand {
                        p: V3::new(x, y, h.z),
                        face: h.face,
                        landing,
                        need: need(theta, crit, soft),
                        cos_t: -h.nz,
                        cosmetic: ctx.cos[h.face as usize],
                    });
                }
            }
        }
        out
    }

    /// Lokaler Mindestabstand der Flächenstützen.
    fn radius(&self, c: &Cand) -> f32 {
        let r_need = self.s0 / c.need.sqrt().max(0.33);
        let q = self.p.min_hold_pct / 100.0;
        let r_load = if q > 0.0 && c.cos_t > 0.05 {
            // Hex-Zelle 0,866·r² · cos θ (projiziert) ≤ Spitze / q_min, 15 % Reserve
            (tip_area(self.p.tip_diameter_mm) / (q * 1.15 * 0.866 * c.cos_t)).sqrt()
        } else {
            f32::INFINITY
        };
        r_need.min(r_load).max(self.s0)
    }

    /// Flächenstützen (gierig, variabler Mindestabstand).
    pub(crate) fn overhangs(&mut self, set: &mut SupportSet, ctx: &Ctx, cands: &[Cand]) {
        for c in cands {
            if c.need < 0.1 || self.near_locked(c.p) {
                continue;
            }
            let r = self.radius(c);
            if self.pts.within(c.p, r * (1.0 - 1e-3)) {
                continue;
            }
            self.pts.insert(c.p, 0);
            if self.p.avoid_cosmetic && c.cosmetic {
                self.skipped += 1;
                continue;
            }
            if !try_push(set, ctx, c.p.into(), c.landing, c.face, Source::Overhang) {
                self.skipped += 1;
            }
        }
    }

    /// Spannweite: Stützen dort, wo eine neue Überhangfläche weiter als die Grün-Schwelle
    /// der Risikokarte von jedem Halt entfernt ist (bis 3 Runden).
    pub(crate) fn span(&mut self, set: &mut SupportSet, ctx: &Ctx) {
        let limit = risk::RiskThresholds::default().span_mm[0];
        for _ in 0..3 {
            let hits = risk::span_hits(&ctx.grid, set, limit);
            let mut added = 0;
            for h in hits {
                let c = V3::from(h.at);
                if self.near_locked(c) || self.pts.within(c, 0.5) {
                    continue;
                }
                if self.place(set, ctx, c, Source::Overhang) {
                    added += 1;
                }
            }
            if added == 0 {
                break;
            }
        }
    }

    /// Fläche je Spitze: wo ein Kontakt mehr als die Grün-Schwelle der Risikokarte trägt, eine
    /// Stütze am fernsten Punkt seiner Einzugsfläche ergänzen (bis 4 Runden).
    pub(crate) fn tip_load(&mut self, set: &mut SupportSet, ctx: &Ctx) {
        let limit = risk::RiskThresholds::default().area_per_tip[0];
        let min_sep = 0.4 * self.s0;
        for _ in 0..4 {
            let over: Vec<V3> = risk::tributary(ctx.m, &ctx.idx, set)
                .into_iter()
                .filter(|(id, t)| t.far_d >= min_sep && risk::area_per_tip(set, *id, t) > limit)
                .map(|(_, t)| t.far)
                .collect();
            let mut added = 0;
            for c in over {
                if self.near_locked(c) || self.pts.within(c, min_sep) {
                    continue;
                }
                if self.place(set, ctx, c, Source::Overhang) {
                    added += 1;
                }
            }
            if added == 0 {
                break;
            }
        }
    }

    /// Lastnachweis je Schicht mit Nachverdichtung (`Peel`) und Verstärken der Spitzen.
    pub(crate) fn hold(&mut self, set: &mut SupportSet, ctx: &Ctx, cands: &[Cand], a_peel: &[f32]) {
        let q = self.p.min_hold_pct / 100.0;
        if q <= 0.0 {
            return;
        }
        let layer = ctx.grid.layer;
        let tip = tip_area(self.p.tip_diameter_mm);
        let band = (1.2 * self.s0).max(2.0 * layer);
        let min_sep = 0.4 * self.s0;
        let reach = 3.0 * self.s0;
        let pool: Vec<&Cand> = cands
            .iter()
            .filter(|c| c.landing.is_none() && !(self.p.avoid_cosmetic && c.cosmetic) && !self.near_locked(c.p))
            .collect();
        let mut used = vec![false; pool.len()];
        // Abstand zum nächsten Kontakt (NaN = noch nicht berechnet)
        let mut dist = vec![f32::NAN; pool.len()];
        for (k, &a) in a_peel.iter().enumerate() {
            if a < MIN_PEEL_AREA_MM2 {
                continue;
            }
            let z = (k + 1) as f32 * layer;
            let want = q * a;
            let mut cap = capacity(set, z);
            if cap >= want {
                continue;
            }
            for lo in [z - band, f32::NEG_INFINITY] {
                while cap < want {
                    let mut best: Option<(usize, f32)> = None;
                    for i in 0..pool.len() {
                        let c = pool[i];
                        if used[i] || c.p.z > z || c.p.z < lo {
                            continue;
                        }
                        if dist[i].is_nan() {
                            dist[i] = self.pts.nearest(c.p, reach).map_or(reach, |(d, _)| d);
                        }
                        if dist[i] >= min_sep && best.is_none_or(|(_, bd)| dist[i] > bd) {
                            best = Some((i, dist[i]));
                        }
                    }
                    let Some((i, _)) = best else { break };
                    used[i] = true;
                    let c = pool[i];
                    self.pts.insert(c.p, 0);
                    for j in 0..pool.len() {
                        if !dist[j].is_nan() {
                            dist[j] = dist[j].min((pool[j].p - c.p).norm());
                        }
                    }
                    if try_push(set, ctx, c.p.into(), None, c.face, Source::Peel) {
                        cap += tip;
                    } else {
                        self.skipped += 1;
                    }
                }
            }
            if cap < want {
                thicken(set, z, want, self.p.tip_diameter_max_mm);
            }
        }
    }

    /// Mindestanzahl Stützen je Insel des Modells.
    pub(crate) fn island_minimum(&mut self, set: &mut SupportSet, ctx: &Ctx) {
        let g = &ctx.grid;
        let (w, h, nl) = (g.w, g.h, g.layers.len());
        if nl == 0 {
            return;
        }
        let band = ((1.0 / g.layer).ceil() as usize).max(2);
        let labs: Vec<_> = g.layers.iter().map(|l| label(l, w, h, 1, true)).collect();
        let layer_of = |z: f32| (z / g.layer).floor().max(0.0) as usize;
        for k in 0..nl {
            let lab = &labs[k];
            let mut held = vec![false; lab.count];
            if k > 0 {
                for i in 0..w * h {
                    if lab.label[i] != u32::MAX && g.layers[k - 1][i] == 1 {
                        held[lab.label[i] as usize] = true;
                    }
                }
            }
            for c in 0..lab.count {
                if held[c] {
                    continue;
                }
                // Region der Insel über `band` Schichten verfolgen (sortierte Pixel je Schicht)
                let mut regions: Vec<Vec<usize>> = vec![(0..w * h).filter(|&i| lab.label[i] == c as u32).collect()];
                for j in k + 1..(k + band).min(nl) {
                    let prev = regions.last().unwrap();
                    let lj = &labs[j];
                    let mut comps: Vec<u32> = prev.iter().map(|&i| lj.label[i]).filter(|&l| l != u32::MAX).collect();
                    comps.sort_unstable();
                    comps.dedup();
                    if comps.is_empty() {
                        break;
                    }
                    regions.push((0..w * h).filter(|&i| comps.binary_search(&lj.label[i]).is_ok()).collect());
                }
                let area = regions.last().unwrap().len() as f32 * g.px_area();
                let required = if area < 1.0 {
                    1
                } else if area < 4.0 {
                    2
                } else {
                    3
                };
                let in_region = |p: V3| {
                    let j = layer_of(p.z);
                    let (px, py) = g.to_px(p.x, p.y);
                    [j, j + 1].iter().any(|&jj| {
                        let Some(r) = jj.checked_sub(k).and_then(|o| regions.get(o)) else { return false };
                        (-1..=1).any(|dy| {
                            (-1..=1).any(|dx| {
                                let (x, y) = (px + dx, py + dy);
                                x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && r.binary_search(&g.idx(x as usize, y as usize)).is_ok()
                            })
                        })
                    })
                };
                let mut chosen: Vec<V3> =
                    set.supports.iter().map(|s| V3::from(s.contact)).filter(|&p| in_region(p)).collect();
                if chosen.len() >= required {
                    continue;
                }
                // Kandidaten: neu hinzukommende Pixel der Region, per Strahl auf die Unterseite
                let z_lo = g.z_bottom(k) - g.layer;
                let z_hi = g.z_bottom(k + regions.len());
                let mut cands: Vec<V3> = Vec::new();
                for (o, r) in regions.iter().enumerate() {
                    let j = k + o;
                    let step = (r.len() / 400).max(1);
                    for &i in r.iter().step_by(step) {
                        if j > 0 && g.layers[j - 1][i] == 1 {
                            continue;
                        }
                        let [x, y] = g.center((i % w) as f32, (i / w) as f32);
                        if let Some((z, _, face)) = ctx.probe(x, y, Some(g.z_bottom(j)))
                            && (z_lo..=z_hi).contains(&z)
                            && !(self.p.avoid_cosmetic && ctx.cos[face as usize])
                        {
                            cands.push(V3::new(x, y, z));
                        }
                    }
                }
                while chosen.len() < required {
                    let pick = cands
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| !self.near_locked(**p))
                        .map(|(i, p)| {
                            let d = chosen.iter().map(|c| (c - p).norm()).fold(f32::INFINITY, f32::min);
                            // ohne Kontakt: tiefster Punkt zuerst
                            (i, if chosen.is_empty() { -p.z } else { d })
                        })
                        .filter(|&(_, d)| chosen.is_empty() || d >= 0.3)
                        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
                    let Some((i, _)) = pick else { break };
                    let p = cands.swap_remove(i);
                    if self.place(set, ctx, p, Source::Island) {
                        chosen.push(p);
                    }
                }
            }
        }
    }
}

/// Tragfähigkeit (mm² Spitzenquerschnitt) der Raft-Stützen mit Kontakt ≤ `z`.
pub(crate) fn capacity(set: &SupportSet, z: f32) -> f32 {
    set.supports.iter().filter(|s| !s.on_model && s.contact[2] <= z).map(|s| tip_area(s.tip_diameter_mm)).sum()
}

/// Spitzen (nicht gesperrter Raft-Stützen unter `z`) gleichmäßig bis `d_max` verstärken.
fn thicken(set: &mut SupportSet, z: f32, want: f32, d_max: f32) {
    for _ in 0..3 {
        let cap = capacity(set, z);
        let n = set.supports.iter().filter(|s| !s.on_model && s.contact[2] <= z).count();
        if cap >= want || n == 0 {
            return;
        }
        let d_req = (want / n as f32 / std::f32::consts::FRAC_PI_4).sqrt().min(d_max);
        for s in set.supports.iter_mut().filter(|s| !s.on_model && !s.locked && s.contact[2] <= z) {
            s.tip_diameter_mm = s.tip_diameter_mm.max(d_req);
        }
    }
}

/// Halt-Quote je Schicht: (z Mitte, Abzugsfläche, q als Anteil); Schichten mit sehr kleiner
/// Abzugsfläche fehlen.
pub(crate) fn hold_profile(set: &SupportSet, a_peel: &[f32], layer: f32) -> Vec<(f32, f32, f32)> {
    let mut raft: Vec<(f32, f32)> =
        set.supports.iter().filter(|s| !s.on_model).map(|s| (s.contact[2], tip_area(s.tip_diameter_mm))).collect();
    raft.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut i, mut cap) = (0, 0.0);
    let mut out = Vec::new();
    for (k, &a) in a_peel.iter().enumerate() {
        let top = (k + 1) as f32 * layer;
        while i < raft.len() && raft[i].0 <= top {
            cap += raft[i].1;
            i += 1;
        }
        if a >= MIN_PEEL_AREA_MM2 {
            out.push(((k as f32 + 0.5) * layer, a, cap / a));
        }
    }
    out
}

/// Kleinste Halt-Quote in den Report (und Hinweis, falls unter `min_hold_pct`).
pub(crate) fn add_hold_to_report(r: &mut SupportReport, set: &SupportSet, a_peel: &[f32], layer: f32) {
    let prof = hold_profile(set, a_peel, layer);
    let Some(&(z, _, q)) = prof.iter().min_by(|a, b| a.2.total_cmp(&b.2)) else { return };
    r.min_hold_pct = Some(q * 100.0);
    r.min_hold_z_mm = Some(z);
    let q_min = set.params.min_hold_pct;
    if q_min > 0.0 && q * 100.0 < q_min {
        r.warnings.push(format!(
            "Halt-Quote {:.2} % bei z = {z:.1} mm unter Mindestwert {q_min} % – Teil kann abreißen (support_risks)",
            q * 100.0
        ));
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use meshkit::primitives::{cuboid, extrude_xz};
    use testmodels as tm;

    /// Würfel 13,2 mm (≈ 2,3 cm³) auf der Ecke; Flächen 54,7° geneigt.
    fn cube_on_corner() -> (Mesh, [f32; 3]) {
        (cuboid(V3::zeros(), V3::repeat(13.2)), [45.0, 35.26, 0.0])
    }

    fn by_source(set: &SupportSet, s: Source) -> usize {
        set.supports.iter().filter(|x| x.source == s).count()
    }

    #[test]
    fn need_is_soft() {
        use super::need;
        assert_eq!(need(0.0, 40.0, 65.0), 1.0);
        assert_eq!(need(40.0, 40.0, 65.0), 1.0);
        assert!((need(54.7, 40.0, 65.0) - 0.412).abs() < 0.01);
        assert_eq!(need(70.0, 40.0, 65.0), 0.0);
        // soft ≤ crit: binär wie v1
        assert_eq!(need(39.0, 40.0, 40.0), 1.0);
        assert_eq!(need(41.0, 40.0, 40.0), 0.0);
    }

    /// Abnahme Paket 1: ≥ 30 Stützen, 1 tiefster Punkt, Kanten, q(z) ≥ 1,5 % überall.
    #[test]
    fn cube_on_corner_is_load_supported() {
        let (m, rot) = cube_on_corner();
        let (set, r) = generate(&m, rot, &Preset::Normal.params(), &Cosmetic::default());
        assert!(r.count >= 30, "{} Stützen", r.count);
        assert_eq!(by_source(&set, Source::Minimum), 1);
        let edge = by_source(&set, Source::Edge);
        assert!(edge >= 3 * 5, "Kanten-Stützen an den 3 Unterkanten: {edge}");
        assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
        let q = r.min_hold_pct.unwrap();
        assert!(q >= 1.5, "Halt-Quote {q} % bei z = {:?}", r.min_hold_z_mm);
        // Minimum an der Ecke (tiefster Punkt)
        let min = set.supports.iter().find(|s| s.source == Source::Minimum).unwrap();
        assert!(min.contact[2].abs() < 0.05 && min.contact[0].abs() < 0.1 && min.contact[1].abs() < 0.1, "{:?}", min.contact);
    }

    /// Praxisfehler: `island_hook` in Rang-1-Lage bekam 1 Stütze (θ_krit 40°).
    #[test]
    fn island_hook_rank1_gets_many_supports() {
        // wie `testdata/island_hook.stl` (testmodels), aber selbst erzeugt: frischer Checkout/CI
        // hat kein testdata/; über die Datei gelesen, damit das Netz verschweißt ist wie dort
        let path = std::env::temp_dir().join(format!("supportgen_island_hook_{}.stl", std::process::id()));
        meshkit::stl::write_binary(&path, &testmodels::island_hook()).unwrap();
        let m = meshkit::stl::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let p = Preset::Normal.params();
        assert_eq!(p.critical_angle_deg, 40.0);
        let (set, r) = generate(&m, [138.45, -33.01, -75.98], &p, &Cosmetic::default());
        assert!(r.count >= 30, "{} Stützen", r.count);
        assert!(r.unsupported_islands.is_empty());
        assert!(by_source(&set, Source::Edge) > 0 && by_source(&set, Source::Minimum) == 1);
        assert!(r.min_hold_pct.unwrap() >= 1.5);
    }

    /// 40°→65°: Anzahl wächst monoton, ohne Sprung > Faktor 3 (v1: 1 → 79).
    #[test]
    fn critical_angle_has_no_jump() {
        let (m, rot) = cube_on_corner();
        let counts: Vec<usize> = [40.0f32, 50.0, 60.0]
            .iter()
            .map(|&c| {
                let p = SupportParams { critical_angle_deg: c, ..Default::default() };
                generate(&m, rot, &p, &Cosmetic::default()).1.count
            })
            .collect();
        assert!(counts.windows(2).all(|w| w[1] >= w[0] && w[1] <= 3 * w[0]), "{counts:?}");
    }

    /// Lastnachweis: höhere Mindestquote → `Peel`-Stützen bis q(z) ≥ q_min.
    #[test]
    fn hold_densifies_with_peel_supports() {
        let p = SupportParams { min_hold_pct: 4.0, ..Default::default() };
        let (set, r) = generate(&tm::cube(), [0.0; 3], &p, &Cosmetic::default());
        assert!(by_source(&set, Source::Peel) > 20, "{}", by_source(&set, Source::Peel));
        assert!(r.min_hold_pct.unwrap() >= 4.0 - 1e-3, "{:?}", r.min_hold_pct);
        // reicht die Fläche nicht, werden Spitzen verstärkt (bis tip_diameter_max_mm)
        let p = SupportParams { min_hold_pct: 8.0, spacing_mm: 4.0, ..Default::default() };
        let (set, r) = generate(&tm::cube(), [0.0; 3], &p, &Cosmetic::default());
        assert!(set.supports.iter().any(|s| s.tip_diameter_mm > 0.35 + 1e-3));
        assert!(set.supports.iter().all(|s| s.tip_diameter_mm <= 0.5 + 1e-4));
        assert!(r.min_hold_pct.unwrap() > 2.5);
    }

    /// Kleine Insel (Zahn 1,6 × 1,6 mm) bekommt mindestens 2 Stützen.
    #[test]
    fn small_island_gets_minimum_count() {
        let thin = extrude_xz(
            &[(0.0, 0.0), (6.0, 0.0), (6.0, 20.0), (24.0, 20.0), (24.0, 14.0), (25.6, 14.0), (25.6, 25.0), (0.0, 25.0)],
            1.6,
        );
        let (set, r) = generate(&thin, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
        assert!(r.unsupported_islands.is_empty());
        let tooth = set.supports.iter().filter(|s| (s.contact[2] - 14.0).abs() < 0.3).count();
        assert!(tooth >= 2, "Zahn: {tooth} Stütze(n)");
    }

    #[test]
    fn presets_resolve_and_scale() {
        let (m, rot) = cube_on_corner();
        let n: Vec<usize> = Preset::ALL
            .iter()
            .map(|&pr| generate(&m, rot, &SupportParams::preset(pr), &Cosmetic::default()).1.count)
            .collect();
        assert!(n[0] > n[1] && n[1] > n[2], "Fein > Normal > Schwer: {n:?}");
    }
}
