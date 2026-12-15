//! Eigener, grober Schicht-Rasterisierer (Nonzero-Winding, robust bei überlappenden Hüllen,
//! z. B. Modell + Stützen). Für Analyse gedacht, nicht für die Druckdatei – die kommt von mslicer.

use meshkit::{Mesh, V3};
use rayon::prelude::*;

pub struct Grid {
    /// Kantenlänge eines Pixels in mm (XY).
    pub voxel: f32,
    /// Schichthöhe in mm.
    pub layer: f32,
    /// Weltkoordinate der linken unteren Pixelecke.
    pub origin: [f32; 2],
    pub w: usize,
    pub h: usize,
    /// Pro Schicht w*h Bytes, 1 = fest.
    pub layers: Vec<Vec<u8>>,
}

impl Grid {
    pub fn idx(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }
    pub fn px_area(&self) -> f32 {
        self.voxel * self.voxel
    }
    pub fn center(&self, x: f32, y: f32) -> [f32; 2] {
        [
            self.origin[0] + (x + 0.5) * self.voxel,
            self.origin[1] + (y + 0.5) * self.voxel,
        ]
    }
    pub fn z_bottom(&self, k: usize) -> f32 {
        k as f32 * self.layer
    }
    pub fn to_px(&self, x: f32, y: f32) -> (isize, isize) {
        (
            ((x - self.origin[0]) / self.voxel).floor() as isize,
            ((y - self.origin[1]) / self.voxel).floor() as isize,
        )
    }
}

/// Rasterisiert ein Netz mit z ≥ 0. Schicht k tastet bei z = (k + 0.5) · layer ab.
pub fn rasterize(mesh: &Mesh, voxel: f32, layer: f32, pad_px: usize) -> Grid {
    let b = mesh.bounds();
    let pad = pad_px as f32 * voxel;
    let origin = [b.min[0] - pad, b.min[1] - pad];
    let w = ((b.max[0] - origin[0] + pad) / voxel).ceil() as usize + 1;
    let h = ((b.max[1] - origin[1] + pad) / voxel).ceil() as usize + 1;
    let n_layers = ((b.max[2].max(0.0)) / layer).ceil().max(1.0) as usize;

    // Dreiecke den Schichten zuordnen, die sie schneiden
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); n_layers];
    for i in 0..mesh.faces.len() {
        let t = mesh.tri(i);
        let zmin = t.iter().map(|v| v.z).fold(f32::INFINITY, f32::min);
        let zmax = t.iter().map(|v| v.z).fold(f32::NEG_INFINITY, f32::max);
        let k0 = ((zmin / layer - 0.5).ceil().max(0.0)) as usize;
        let k1 = ((zmax / layer - 0.5).floor()) as isize;
        if k1 < 0 {
            continue;
        }
        for k in k0..=(k1 as usize).min(n_layers - 1) {
            buckets[k].push(i as u32);
        }
    }

    let layers = (0..n_layers)
        .into_par_iter()
        .map(|k| {
            let zc = (k as f32 + 0.5) * layer;
            raster_layer(mesh, &buckets[k], zc, origin, voxel, w, h)
        })
        .collect();

    Grid { voxel, layer, origin, w, h, layers }
}

fn raster_layer(
    mesh: &Mesh,
    faces: &[u32],
    zc: f32,
    origin: [f32; 2],
    voxel: f32,
    w: usize,
    h: usize,
) -> Vec<u8> {
    let mut rows: Vec<Vec<(f32, i32)>> = vec![Vec::new(); h];
    for &f in faces {
        let t = mesh.tri(f as usize);
        let n = mesh.raw_normal(f as usize);
        if n.x.abs() + n.y.abs() < 1e-12 {
            continue;
        }
        let d = [t[0].z - zc, t[1].z - zc, t[2].z - zc];
        let mut pts = [[0.0f32; 2]; 2];
        let mut c = 0;
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            if (d[i] >= 0.0) != (d[j] >= 0.0) {
                // Von der „kleineren“ Ecke aus interpolieren: Nachbardreiecke liefern für ihre
                // gemeinsame Kante bitgleich denselben Punkt (sonst fehlen bei schrägen Kanten
                // einzelne Zeilen – Löcher bzw. Schein-Inseln, z. B. an Querstreben).
                let key = |v: V3| (v.z, v.x, v.y);
                let (i, j) = if key(t[i]) <= key(t[j]) { (i, j) } else { (j, i) };
                let s = d[i] / (d[i] - d[j]);
                let p = t[i] + (t[j] - t[i]) * s;
                if c < 2 {
                    pts[c] = [p.x, p.y];
                }
                c += 1;
            }
        }
        if c != 2 {
            continue;
        }
        let (mut p, mut q) = (pts[0], pts[1]);
        let (sx, sy) = (q[0] - p[0], q[1] - p[1]);
        // Außennormale des Segments (sy, -sx) soll zur Flächennormale passen → Polygon CCW
        if sy * n.x - sx * n.y < 0.0 {
            std::mem::swap(&mut p, &mut q);
        }
        let dy = q[1] - p[1];
        if dy == 0.0 {
            continue;
        }
        let winding = if dy > 0.0 { -1 } else { 1 };
        let (ylo, yhi) = (p[1].min(q[1]), p[1].max(q[1]));
        let r0 = ((ylo - origin[1]) / voxel - 0.5).ceil().max(0.0) as usize;
        let r1 = ((yhi - origin[1]) / voxel - 0.5).ceil() as isize - 1; // halboffen
        if r1 < 0 {
            continue;
        }
        for r in r0..=(r1 as usize).min(h - 1) {
            let y = origin[1] + (r as f32 + 0.5) * voxel;
            let x = p[0] + (y - p[1]) * (q[0] - p[0]) / dy;
            rows[r].push((x, winding));
        }
    }
    let mut out = vec![0u8; w * h];
    for (r, row) in rows.iter_mut().enumerate() {
        if row.is_empty() {
            continue;
        }
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut wind = 0;
        for i in 0..row.len() - 1 {
            wind += row[i].1;
            if wind > 0 {
                let a = ((row[i].0 - origin[0]) / voxel - 0.5).ceil().max(0.0) as usize;
                let b = ((row[i + 1].0 - origin[0]) / voxel - 0.5).ceil().max(0.0) as usize;
                for x in a..b.min(w) {
                    out[r * w + x] = 1;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use meshkit::{V3, primitives::*};

    #[test]
    fn cube_area_and_layers() {
        let m = cuboid(V3::new(-5.0, -5.0, 0.0), V3::new(5.0, 5.0, 4.0));
        let g = rasterize(&m, 0.5, 0.5, 2);
        assert_eq!(g.layers.len(), 8);
        for l in &g.layers {
            let n: usize = l.iter().map(|&v| v as usize).sum();
            assert_eq!(n, 400, "10x10 mm bei 0.5 mm = 400 px");
        }
    }

    #[test]
    fn overlapping_and_hollow() {
        let mut m = cuboid(V3::new(0.0, 0.0, 0.0), V3::new(10.0, 10.0, 2.0));
        m.append(&cuboid(V3::new(5.0, 0.0, 0.0), V3::new(15.0, 10.0, 2.0))); // Überlappung → Vereinigung
        let g = rasterize(&m, 1.0, 1.0, 1);
        let n: usize = g.layers[0].iter().map(|&v| v as usize).sum();
        assert_eq!(n, 150);

        let mut s = sphere(V3::new(0.0, 0.0, 10.0), 10.0, 64);
        s.append(&sphere(V3::new(0.0, 0.0, 10.0), 8.0, 64).flipped());
        let g = rasterize(&s, 0.5, 0.5, 1);
        let mid = &g.layers[20];
        let n: usize = mid.iter().map(|&v| v as usize).sum();
        let ring = std::f32::consts::PI * (100.0 - 64.0) / 0.25;
        assert!((n as f32 - ring).abs() / ring < 0.05, "{n} vs {ring}");
    }
}
