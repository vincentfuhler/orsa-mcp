//! Index für vertikale Strahlen (parallel zu Z). Stützen stehen senkrecht – mehr braucht v0 nicht.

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
}
