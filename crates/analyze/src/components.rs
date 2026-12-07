//! Zusammenhangskomponenten pro Schicht und schichtübergreifende Union-Find-Auswertung.

use crate::raster::Grid;

pub struct Labels {
    pub label: Vec<u32>, // u32::MAX = nicht Teil der gesuchten Klasse
    pub count: usize,
    pub area: Vec<u32>,
    pub sum: Vec<[f64; 2]>,
    pub touches_border: Vec<bool>,
}

/// Label für Pixel mit `layer[i] == value`. `diag`: 8er- statt 4er-Nachbarschaft.
pub fn label(layer: &[u8], w: usize, h: usize, value: u8, diag: bool) -> Labels {
    let mut label = vec![u32::MAX; w * h];
    let mut area = Vec::new();
    let mut sum = Vec::new();
    let mut border = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if layer[start] != value || label[start] != u32::MAX {
            continue;
        }
        let id = area.len() as u32;
        let (mut a, mut s, mut b) = (0u32, [0f64; 2], false);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            a += 1;
            s[0] += x as f64;
            s[1] += y as f64;
            if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                b = true;
            }
            let mut visit = |nx: isize, ny: isize| {
                if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                    return;
                }
                let j = ny as usize * w + nx as usize;
                if layer[j] == value && label[j] == u32::MAX {
                    label[j] = id;
                    stack.push(j);
                }
            };
            let (x, y) = (x as isize, y as isize);
            visit(x - 1, y);
            visit(x + 1, y);
            visit(x, y - 1);
            visit(x, y + 1);
            if diag {
                visit(x - 1, y - 1);
                visit(x + 1, y - 1);
                visit(x - 1, y + 1);
                visit(x + 1, y + 1);
            }
        }
        area.push(a);
        sum.push(s);
        border.push(b);
    }
    Labels { label, count: area.len(), area, sum, touches_border: border }
}

pub struct UnionFind {
    pub parent: Vec<u32>,
    pub vented: Vec<bool>,
    pub size: Vec<u64>,
}

impl UnionFind {
    pub fn new() -> Self {
        Self { parent: Vec::new(), vented: Vec::new(), size: Vec::new() }
    }
    pub fn add(&mut self, vented: bool, size: u64) -> u32 {
        self.parent.push(self.parent.len() as u32);
        self.vented.push(vented);
        self.size.push(size);
        (self.parent.len() - 1) as u32
    }
    pub fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let p = self.parent[x as usize];
            self.parent[x as usize] = self.parent[p as usize];
            x = p;
        }
        x
    }
    pub fn union(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        let (big, small) = if self.size[ra as usize] >= self.size[rb as usize] { (ra, rb) } else { (rb, ra) };
        self.parent[small as usize] = big;
        self.size[big as usize] += self.size[small as usize];
        self.vented[big as usize] |= self.vented[small as usize];
    }
}

impl Default for UnionFind {
    fn default() -> Self {
        Self::new()
    }
}

/// Ein abgeschlossener Leerraum-Bereich zu einem Zeitpunkt, an dem er (noch) nicht belüftet war.
#[derive(Clone, Debug)]
pub struct PocketEvent {
    pub layer: usize,
    pub node: u32,
    pub label: u32,
    pub area_px: u32,
    pub centroid_px: [f64; 2],
}

pub struct VoidPass {
    pub uf: UnionFind,
    pub events: Vec<PocketEvent>,
    /// Pro Schicht: Knoten-IDs der Leerraum-Komponenten (für Hohlraum-Auswertung).
    pub nodes_per_layer: Vec<Vec<u32>>,
    pub labels_area: Vec<Vec<u32>>,
    pub labels_sum: Vec<Vec<[f64; 2]>>,
}

/// Leerraum-Durchlauf. `bottom_up`: Schichtreihenfolge 0..n (Saugnapf-Sicht, „vorherige“ Schicht
/// liegt darunter); sonst n..0 (Harzfallen-Sicht, Schwerkraft beim hängenden Teil).
/// `start_open`/`end_open`: die virtuelle Schicht vor der ersten / nach der letzten ist offen.
pub fn void_pass(g: &Grid, bottom_up: bool, start_open: bool, end_open: bool) -> VoidPass {
    let n = g.layers.len();
    let order: Vec<usize> = if bottom_up { (0..n).collect() } else { (0..n).rev().collect() };
    let mut uf = UnionFind::new();
    let outside = uf.add(true, 0);
    let mut events = Vec::new();
    let mut prev: Option<(Vec<u32>, Vec<u32>)> = None; // (pixel label, node per label)
    let mut nodes_per_layer = vec![Vec::new(); n];
    let mut labels_area = vec![Vec::new(); n];
    let mut labels_sum = vec![Vec::new(); n];
    for &k in &order {
        let lab = label(&g.layers[k], g.w, g.h, 0, false);
        let nodes: Vec<u32> = (0..lab.count)
            .map(|c| {
                let id = uf.add(false, lab.area[c] as u64);
                if lab.touches_border[c] {
                    uf.union(id, outside);
                }
                id
            })
            .collect();
        match &prev {
            None => {
                if start_open {
                    for &id in &nodes {
                        uf.union(id, outside);
                    }
                }
            }
            Some((plab, pnodes)) => {
                // Pro (aktuelles Label, vorheriges Label) nur einmal vereinigen
                let mut last = (u32::MAX, u32::MAX);
                for i in 0..g.w * g.h {
                    let (a, b) = (lab.label[i], plab[i]);
                    if a != u32::MAX && b != u32::MAX && (a, b) != last {
                        uf.union(nodes[a as usize], pnodes[b as usize]);
                        last = (a, b);
                    }
                }
            }
        }
        for c in 0..lab.count {
            if lab.touches_border[c] {
                continue;
            }
            let r = uf.find(nodes[c]);
            if !uf.vented[r as usize] {
                let s = lab.sum[c];
                let a = lab.area[c] as f64;
                events.push(PocketEvent {
                    layer: k,
                    node: nodes[c],
                    label: c as u32,
                    area_px: lab.area[c],
                    centroid_px: [s[0] / a, s[1] / a],
                });
            }
        }
        nodes_per_layer[k] = nodes.clone();
        labels_area[k] = lab.area.clone();
        labels_sum[k] = lab.sum.clone();
        prev = Some((lab.label, nodes));
    }
    // Abschluss: virtuelle Schicht nach der letzten
    if end_open
        && let Some((_, pnodes)) = &prev {
            for &id in pnodes {
                uf.union(id, outside);
            }
        }
    VoidPass { uf, events, nodes_per_layer, labels_area, labels_sum }
}
