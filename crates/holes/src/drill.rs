//! Bohren: Differenz des Modells mit den Bohrkörpern ([`Hole::cylinder`]) per Manifold.
//!
//! Manifold (Apache-2.0, <https://github.com/elalish/manifold>) garantiert für mannigfaltige
//! Eingaben ein mannigfaltiges Ergebnis; wir prüfen es danach trotzdem mit
//! [`Mesh::edge_report`]. Jedes Eingabedreieck bekommt eine eigene `faceID`, damit Manifold
//! abseits der Löcher nichts zusammenfasst und die Herkunft jedes Ergebnis-Dreiecks bekannt ist
//! (für Sichtflächen, die an Dreiecks-Indizes hängen).

use anyhow::{Result, anyhow, bail, ensure};
use manifold3d::{
    manifold::Manifold,
    mesh::{MeshGL, MeshGLOptions},
};
use meshkit::{Mesh, V3};

use crate::Hole;

/// Herkunft eines Ergebnis-Dreiecks, das aus keinem Eingabedreieck stammt (Lochwand).
pub const NEW_FACE: u32 = u32::MAX;

/// Bohrt die Löcher (Modellrahmen) ins Netz. Ergebnis ist wasserdicht, sonst Fehler.
pub fn drill(mesh: &Mesh, holes: &[Hole]) -> Result<Mesh> {
    drill_mapped(mesh, holes).map(|(m, _)| m)
}

/// Wie [`drill`]; zusätzlich je Ergebnis-Dreieck sein Dreieck in `mesh` ([`NEW_FACE`]: Wand
/// eines Lochs). Ohne Löcher: das Netz unverändert (Herkunft = Identität).
pub fn drill_mapped(mesh: &Mesh, holes: &[Hole]) -> Result<(Mesh, Vec<u32>)> {
    if holes.is_empty() {
        return Ok((mesh.clone(), (0..mesh.faces.len() as u32).collect()));
    }
    for h in holes {
        h.validate()?;
    }
    // verschweißen (STL-Import liefert je Dreieck eigene Ecken); Herkunft merken
    let mut welded = mesh.clone();
    let weld = welded.weld_map();
    let mut origin_of_welded = vec![0u32; welded.faces.len()];
    for (i, w) in weld.iter().enumerate() {
        if let Some(w) = w {
            origin_of_welded[*w as usize] = i as u32;
        }
    }
    let topo = welded.edge_report();
    ensure!(
        topo.watertight,
        "Netz nicht wasserdicht ({} offene, {} nicht-mannigfaltige Kanten) – vor dem Bohren reparieren",
        topo.boundary_edges,
        topo.non_manifold_edges
    );
    // faceID 1.. = Eingabedreieck + 1; 0 = Bohrkörper
    let ids: Vec<u32> = (1..=welded.faces.len() as u32).collect();
    let model = to_manifold(&welded, Some(&ids)).map_err(|e| anyhow!("Netz für das Bohren ungeeignet: {e}"))?;
    let mut parts = vec![model];
    for h in holes {
        let cyl = h.cylinder();
        let zeros = vec![0u32; cyl.faces.len()];
        parts.push(to_manifold(&cyl, Some(&zeros)).map_err(|e| anyhow!("Bohrkörper {}: {e}", h.id))?);
    }
    let result = Manifold::batch_difference(&parts);
    result.status().map_err(|e| anyhow!("Bohren fehlgeschlagen: {e:?}"))?;
    if result.is_empty() {
        bail!("Bohren fehlgeschlagen: kein Netz übrig");
    }
    let gl = result.to_meshgl();
    let np = gl.num_prop();
    let props = gl.vert_properties();
    let vertices: Vec<V3> = props.chunks_exact(np).map(|p| V3::new(p[0], p[1], p[2])).collect();
    let tri = gl.tri_verts();
    let faces: Vec<[u32; 3]> = tri.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let face_id = gl.face_id();
    let origin: Vec<u32> = (0..faces.len())
        .map(|i| match face_id.get(i).copied().unwrap_or(0) {
            0 => NEW_FACE,
            id => origin_of_welded.get(id as usize - 1).copied().unwrap_or(NEW_FACE),
        })
        .collect();
    let out = Mesh::new(vertices, faces);
    let e = out.edge_report();
    ensure!(
        e.watertight && e.inconsistent_edges == 0,
        "Bohren lieferte kein wasserdichtes Netz ({} offene, {} nicht-mannigfaltige, {} gekippte Kanten)",
        e.boundary_edges,
        e.non_manifold_edges,
        e.inconsistent_edges
    );
    Ok((out, origin))
}

fn to_manifold(m: &Mesh, face_id: Option<&[u32]>) -> Result<Manifold> {
    let props: Vec<f32> = m.vertices.iter().flat_map(|v| [v.x, v.y, v.z]).collect();
    let tri: Vec<u32> = m.faces.iter().flatten().copied().collect();
    let mut opts = MeshGLOptions::new();
    if let Some(ids) = face_id {
        opts = opts.face_id(ids);
    }
    let gl = MeshGL::new_with_options(&props, 3, &tri, opts).map_err(|e| anyhow!("{e:?}"))?;
    Manifold::from_meshgl(&gl).map_err(|e| anyhow!("{e:?}"))
}
