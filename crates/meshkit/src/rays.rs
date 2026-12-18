//! Strahl-Indizes: [`VerticalIndex`] für senkrechte Strahlen (Stützen stehen senkrecht),
//! [`LineIndex`] (BVH) für Geraden beliebiger Richtung (z. B. Bohrrichtung von Löchern).

use crate::{Mesh, V3};

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub z: f32,
    pub face: u32,
    /// Z-Komponente der (normierten) Flächennormale: <0 = Unterseite, >0 = Oberseite.
    pub nz: f32,
}

pub struct VerticalIndex<'a> {
    mesh: &'a Mesh,
    min: [f32; 2],
    cell: f32,
    dims: [usize; 2],
    cells: Vec<Vec<u32>>,
}

impl<'a> VerticalIndex<'a> {
    pub fn new(mesh: &'a Mesh) -> Self {
        let b = mesh.bounds();
        let size = b.size();
        let area = (size[0] * size[1]).max(1e-6);
        let target = (mesh.faces.len() as f32 / 4.0).max(1.0);
        let cell = (area / target).sqrt().max(0.05);
        let dims = [
            ((size[0] / cell).ceil() as usize).max(1),
            ((size[1] / cell).ceil() as usize).max(1),
        ];
        let mut cells = vec![Vec::new(); dims[0] * dims[1]];
        let min = [b.min[0], b.min[1]];
        for (i, _) in mesh.faces.iter().enumerate() {
            let t = mesh.tri(i);
            let lo = |k: usize| t.iter().map(|v| v[k]).fold(f32::INFINITY, f32::min);
            let hi = |k: usize| t.iter().map(|v| v[k]).fold(f32::NEG_INFINITY, f32::max);
            let cx = |x: f32, k: usize| (((x - min[k]) / cell).floor().max(0.0) as usize).min(dims[k] - 1);
            for y in cx(lo(1), 1)..=cx(hi(1), 1) {
                for x in cx(lo(0), 0)..=cx(hi(0), 0) {
                    cells[y * dims[0] + x].push(i as u32);
                }
            }
        }
        Self { mesh, min, cell, dims, cells }
    }

    /// Alle Schnittpunkte der senkrechten Geraden durch (x, y), aufsteigend nach z.
    pub fn hits(&self, x: f32, y: f32) -> Vec<Hit> {
        let cx = ((x - self.min[0]) / self.cell).floor();
        let cy = ((y - self.min[1]) / self.cell).floor();
        if cx < 0.0 || cy < 0.0 || cx as usize >= self.dims[0] || cy as usize >= self.dims[1] {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &f in &self.cells[cy as usize * self.dims[0] + cx as usize] {
            let [a, b, c] = self.mesh.tri(f as usize);
            if let Some(z) = vertical_intersect(a, b, c, x, y) {
                out.push(Hit { z, face: f, nz: self.mesh.normal(f as usize).z });
            }
        }
        out.sort_by(|a, b| a.z.total_cmp(&b.z));
        // Doppeltreffer auf gemeinsamen Kanten zusammenfassen
        out.dedup_by(|b, a| (a.z - b.z).abs() < 1e-5 && a.nz.signum() == b.nz.signum());
        out
    }
}

fn vertical_intersect(a: V3, b: V3, c: V3, x: f32, y: f32) -> Option<f32> {
    let d = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if d.abs() < 1e-12 {
        return None; // senkrechtes Dreieck
    }
    let w1 = ((x - a.x) * (c.y - a.y) - (c.x - a.x) * (y - a.y)) / d;
    let w2 = ((b.x - a.x) * (y - a.y) - (x - a.x) * (b.y - a.y)) / d;
    let w0 = 1.0 - w1 - w2;
    let eps = -1e-6;
    (w0 >= eps && w1 >= eps && w2 >= eps).then(|| w0 * a.z + w1 * b.z + w2 * c.z)
}

/// Schnitt einer Geraden mit dem Netz (siehe [`LineIndex::hits`]).
#[derive(Clone, Copy, Debug)]
pub struct LineHit {
    /// Parameter entlang der Geraden: Punkt = origin + t · dir (`dir` normiert)
    pub t: f32,
    pub face: u32,
    /// Die Gerade tritt hier in das Material ein (Normale gegen die Richtung)
    pub entering: bool,
}

/// Bounding-Volume-Hierarchie über die Dreiecke für Geraden beliebiger Richtung.
pub struct LineIndex<'a> {
    mesh: &'a Mesh,
    bvh: LineBvh,
}

impl<'a> LineIndex<'a> {
    pub fn new(mesh: &'a Mesh) -> Self {
        Self { mesh, bvh: LineBvh::new(mesh) }
    }

    /// Alle Schnitte der Geraden `origin + t · dir` (beide Richtungen) aufsteigend nach `t`;
    /// Doppeltreffer auf gemeinsamen Kanten zusammengefasst.
    pub fn hits(&self, origin: V3, dir: V3) -> Vec<LineHit> {
        self.bvh.hits(self.mesh, origin, dir)
    }
}

/// Wie [`LineIndex`], aber ohne geliehenes Netz: zum Zwischenspeichern neben einem eigenen Netz
/// (Abfragen mit genau dem Netz, über das gebaut wurde).
pub struct LineBvh {
    nodes: Vec<Node>,
    order: Vec<u32>,
}

struct Node {
    min: V3,
    max: V3,
    /// Blatt: `count > 0`, Dreiecke `order[first..first+count]`; sonst Kinder `first`, `first+1`
    first: u32,
    count: u32,
}

impl LineBvh {
    pub fn new(mesh: &Mesh) -> Self {
        let n = mesh.faces.len();
        let boxes: Vec<(V3, V3, V3)> = (0..n)
            .map(|i| {
                let [a, b, c] = mesh.tri(i);
                let lo = a.inf(&b).inf(&c);
                let hi = a.sup(&b).sup(&c);
                (lo, hi, (lo + hi) * 0.5)
            })
            .collect();
        let mut order: Vec<u32> = (0..n as u32).collect();
        let mut nodes = Vec::with_capacity(2 * n / 4 + 1);
        nodes.push(Node { min: V3::zeros(), max: V3::zeros(), first: 0, count: 0 });
        let mut stack = vec![(0usize, 0usize, n)];
        while let Some((node, lo, hi)) = stack.pop() {
            let (mut bmin, mut bmax) = (V3::repeat(f32::INFINITY), V3::repeat(f32::NEG_INFINITY));
            let (mut cmin, mut cmax) = (V3::repeat(f32::INFINITY), V3::repeat(f32::NEG_INFINITY));
            for &f in &order[lo..hi] {
                let (a, b, c) = boxes[f as usize];
                bmin = bmin.inf(&a);
                bmax = bmax.sup(&b);
                cmin = cmin.inf(&c);
                cmax = cmax.sup(&c);
            }
            nodes[node].min = bmin;
            nodes[node].max = bmax;
            let ext = cmax - cmin;
            if hi - lo <= 8 || ext.max() <= 0.0 {
                nodes[node].first = lo as u32;
                nodes[node].count = (hi - lo) as u32;
                continue;
            }
            let axis = if ext.x >= ext.y && ext.x >= ext.z { 0 } else if ext.y >= ext.z { 1 } else { 2 };
            let mid = (lo + hi) / 2;
            order[lo..hi].select_nth_unstable_by(mid - lo, |&a, &b| boxes[a as usize].2[axis].total_cmp(&boxes[b as usize].2[axis]));
            let left = nodes.len();
            nodes.push(Node { min: V3::zeros(), max: V3::zeros(), first: 0, count: 0 });
            nodes.push(Node { min: V3::zeros(), max: V3::zeros(), first: 0, count: 0 });
            nodes[node].first = left as u32;
            stack.push((left, lo, mid));
            stack.push((left + 1, mid, hi));
        }
        Self { nodes, order }
    }

    /// Wie [`LineIndex::hits`]; `mesh` muss das Netz sein, über das gebaut wurde (sonst leer).
    pub fn hits(&self, mesh: &Mesh, origin: V3, dir: V3) -> Vec<LineHit> {
        let d = dir.normalize();
        let inv = V3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        let mut out = Vec::new();
        if mesh.faces.is_empty() || mesh.faces.len() != self.order.len() {
            return out;
        }
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if !slab(origin, inv, n.min, n.max) {
                continue;
            }
            if n.count > 0 {
                for &f in &self.order[n.first as usize..(n.first + n.count) as usize] {
                    let [a, b, c] = mesh.tri(f as usize);
                    if let Some(t) = line_tri(origin, d, a, b, c) {
                        let nrm = (b - a).cross(&(c - a));
                        out.push(LineHit { t, face: f, entering: nrm.dot(&d) < 0.0 });
                    }
                }
            } else {
                stack.push(n.first as usize);
                stack.push(n.first as usize + 1);
            }
        }
        out.sort_by(|a, b| a.t.total_cmp(&b.t));
        out.dedup_by(|b, a| (a.t - b.t).abs() < 1e-5 && a.entering == b.entering);
        out
    }
}

/// Schneidet die (beidseitig unendliche) Gerade die Box?
fn slab(o: V3, inv: V3, min: V3, max: V3) -> bool {
    let (mut t0, mut t1) = (f32::NEG_INFINITY, f32::INFINITY);
    for k in 0..3 {
        if inv[k].is_infinite() {
            if o[k] < min[k] - 1e-6 || o[k] > max[k] + 1e-6 {
                return false;
            }
            continue;
        }
        let (a, b) = ((min[k] - o[k]) * inv[k], (max[k] - o[k]) * inv[k]);
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    t0 <= t1 + 1e-6
}

/// Möller–Trumbore ohne Richtungsbeschränkung (Gerade statt Strahl).
fn line_tri(o: V3, d: V3, a: V3, b: V3, c: V3) -> Option<f32> {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(&e2);
    let det = e1.dot(&p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(&p) * inv;
    let eps = 1e-6;
    if !(-eps..=1.0 + eps).contains(&u) {
        return None;
    }
    let q = s.cross(&e1);
    let v = d.dot(&q) * inv;
    if v < -eps || u + v > 1.0 + eps {
        return None;
    }
    Some(e2.dot(&q) * inv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::cuboid;

    #[test]
    fn cube_hits() {
        let m = cuboid(V3::new(0.0, 0.0, 1.0), V3::new(4.0, 4.0, 3.0));
        let idx = VerticalIndex::new(&m);
        let h = idx.hits(1.3, 2.7);
        assert_eq!(h.len(), 2);
        assert!((h[0].z - 1.0).abs() < 1e-5 && h[0].nz < -0.99);
        assert!((h[1].z - 3.0).abs() < 1e-5 && h[1].nz > 0.99);
        assert!(idx.hits(5.0, 1.0).is_empty());
    }

    #[test]
    fn line_hits_any_direction() {
        let m = cuboid(V3::new(0.0, 0.0, 0.0), V3::new(4.0, 4.0, 4.0));
        let idx = LineIndex::new(&m);
        let d = V3::new(1.0, 1.0, 0.0);
        let h = idx.hits(V3::new(1.0, 0.5, 2.0), d);
        assert_eq!(h.len(), 2, "{h:?}");
        assert!(h[0].entering && !h[1].entering);
        assert!((h[0].t + 0.5 * 2f32.sqrt()).abs() < 1e-4, "{}", h[0].t);
        assert!((h[1].t - 3.0 * 2f32.sqrt()).abs() < 1e-4, "{}", h[1].t);
        // senkrecht, außerhalb
        assert!(idx.hits(V3::new(5.0, 1.0, 0.0), V3::z()).is_empty());
        let big = crate::primitives::sphere(V3::zeros(), 10.0, 64);
        let idx = LineIndex::new(&big);
        let h = idx.hits(V3::zeros(), V3::new(0.3, -0.2, 0.9));
        assert_eq!(h.len(), 2);
        assert!((h[0].t + 10.0).abs() < 0.1 && (h[1].t - 10.0).abs() < 0.1, "{h:?}");
    }
}
