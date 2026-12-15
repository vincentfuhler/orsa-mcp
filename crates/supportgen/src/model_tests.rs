//! Tests Datenmodell v2: JSON-Roundtrip, v1-Kompatibilität, Geometrie identisch zu v1 (Stützen;
//! Raft, solange alle Füße eine Gruppe bilden), `FaceRanges`, Sperren/Neu-Generieren, Herkunft.

use crate::*;
use meshkit::primitives;
use nalgebra::Vector2;
use testmodels as tm;

/// `print_meshes` aus v1 (nur Stützen + Raft, Druck-Rahmen), wörtlich übernommen: liest alle
/// Maße aus `params` (v1 kannte weder `raft` noch Fuß-Ø je Stütze).
fn legacy_print_meshes(set: &SupportSet) -> Mesh {
    let (mut m, raft) = legacy_parts(set);
    m.append(&raft);
    m
}

/// v1-Netz getrennt in Stützen und Raft (eine Hülle um alle Füße).
fn legacy_parts(set: &SupportSet) -> (Mesh, Mesh) {
    let p = &set.params;
    let off = p.raft_thickness_mm + p.lift_mm;
    let mut out = Mesh::default();
    let seg = p.segments.max(6);
    let raft_top = p.raft_thickness_mm;
    let mut raft_pts: Vec<Vector2<f32>> = Vec::new();
    let pen = p.tip_penetration_mm;
    for s in &set.supports {
        let tip_r = s.tip_diameter_mm * 0.5;
        let r = s.shaft_diameter_mm * 0.5;
        let c = V3::from(s.contact) + V3::new(0.0, 0.0, off);
        let top = c + V3::new(0.0, 0.0, pen);
        let tl = p.tip_length_mm;
        if s.on_model {
            let l = V3::from(s.landing) + V3::new(0.0, 0.0, off);
            let gap = c.z - l.z;
            if gap < 2.0 * tl {
                let mid = V3::new(c.x, c.y, (c.z + l.z) * 0.5);
                out.append(&primitives::frustum(l - V3::z() * pen, tip_r, mid, r.min(gap * 0.4), seg));
                out.append(&primitives::frustum(mid, r.min(gap * 0.4), top, tip_r, seg));
            } else {
                let lb = l - V3::z() * pen;
                let lt = l + V3::z() * tl;
                let t = c - V3::z() * tl;
                out.append(&primitives::frustum(lb, tip_r, lt, r, seg));
                out.append(&primitives::cylinder(lt, t, r, seg));
                out.append(&primitives::frustum(t, r, top, tip_r, seg));
            }
        } else {
            let base_h = 1.0f32;
            let base_r = p.base_diameter_mm * 0.5;
            let b0 = V3::new(c.x, c.y, raft_top - 0.2);
            let b1 = V3::new(c.x, c.y, raft_top + base_h);
            let t = V3::new(c.x, c.y, (c.z - tl).max(b1.z));
            out.append(&primitives::frustum(b0, base_r, b1, r, seg));
            if t.z > b1.z {
                out.append(&primitives::cylinder(b1, t, r, seg));
            }
            out.append(&primitives::frustum(t, r, top, tip_r, seg));
            let rr = base_r + p.raft_margin_mm;
            for k in 0..12 {
                let a = k as f32 / 12.0 * std::f32::consts::TAU;
                raft_pts.push(Vector2::new(c.x + rr * a.cos(), c.y + rr * a.sin()));
            }
        }
    }
    let mut raft = Mesh::default();
    if raft_pts.len() >= 3 {
        let hull = convex_hull(raft_pts);
        raft.append(&primitives::extrude(&hull, 0.0, raft_top));
    }
    (out, raft)
}

fn assert_same(a: &Mesh, b: &Mesh) {
    assert_eq!(a.faces, b.faces);
    assert_eq!(a.vertices.len(), b.vertices.len());
    assert!(a.vertices.iter().zip(&b.vertices).all(|(x, y)| x == y), "Vertices weichen ab");
}

/// v1-JSON, wie `serde_json::to_string(&SupportSet)` vor v2 es schrieb.
const V1_JSON: &str = r#"{
  "rotation_deg": [0.0, 0.0, 0.0],
  "params": {"tip_diameter_mm":0.35,"shaft_diameter_mm":0.9,"base_diameter_mm":2.4,"tip_length_mm":1.5,
             "tip_penetration_mm":0.25,"spacing_mm":2.5,"critical_angle_deg":40.0,"lift_mm":4.0,
             "raft_thickness_mm":1.2,"raft_margin_mm":1.5,"allow_on_model":true,"avoid_cosmetic":true,
             "skip_closed_cavities":true,"island_passes":4,"verify_voxel_mm":null,"segments":10},
  "supports": [
    {"id":1,"contact":[1.0,2.0,0.0],"landing":[1.0,2.0,-4.0],"on_model":false,"tip_diameter_mm":0.35,
     "shaft_diameter_mm":0.9,"source":"overhang","cosmetic":false},
    {"id":2,"contact":[-3.0,1.0,8.0],"landing":[-3.0,1.0,6.5],"on_model":true,"tip_diameter_mm":0.3,
     "shaft_diameter_mm":0.8,"source":"island","cosmetic":true},
    {"id":5,"contact":[4.0,-2.0,9.0],"landing":[4.0,-2.0,2.0],"on_model":true,"tip_diameter_mm":0.5,
     "shaft_diameter_mm":1.0,"source":"manual","cosmetic":false}
  ],
  "next_id": 6
}"#;

#[test]
fn v1_json_is_migrated() {
    let set: SupportSet = serde_json::from_str(V1_JSON).unwrap();
    assert_eq!(set.version, SUPPORT_SET_VERSION);
    assert_eq!(set.raft, Raft { thickness_mm: 1.2, margin_mm: 1.5, lift_mm: 4.0 });
    assert!(set.supports.iter().all(|s| s.base_diameter_mm == 2.4 && !s.locked && s.normal.is_none()));
    assert_eq!(set.next_id, 6);
    assert!(set.braces.is_empty());
    assert_eq!(set.rev, 0);
    assert_eq!(set.supports[2].source, Source::Manual);
    assert!((set.model_z_offset() - 5.2).abs() < 1e-6);
    // Geometrie identisch zu v1 (Raft-, Modell- und kurze/lange Modell-Landung)
    assert_same(&print_meshes(&set).0, &legacy_print_meshes(&set));
}

#[test]
fn newer_version_rejected_and_aliases() {
    let mut v: serde_json::Value = serde_json::from_str(V1_JSON).unwrap();
    v["version"] = 99.into();
    assert!(serde_json::from_value::<SupportSet>(v).is_err());
    assert_eq!(serde_json::from_str::<Source>("\"user\"").unwrap(), Source::Manual);
    assert_eq!(serde_json::from_str::<Source>("\"claude\"").unwrap(), Source::Assistant);
    assert_eq!(serde_json::to_string(&Source::Assistant).unwrap(), "\"assistant\"");
}

/// Teilnetz der Dreiecke `faces` (Ecken neu nummeriert; `print_meshes` legt die Ecken einer
/// Stütze zusammenhängend ab).
fn sub_mesh(m: &Mesh, faces: std::ops::Range<u32>) -> Mesh {
    let f = &m.faces[faces.start as usize..faces.end as usize];
    let lo = *f.iter().flatten().min().unwrap();
    let hi = *f.iter().flatten().max().unwrap();
    Mesh::new(m.vertices[lo as usize..=hi as usize].to_vec(), f.iter().map(|t| t.map(|i| i - lo)).collect())
}

/// Geometrie v2 (`GEOMETRY_VERSION` 2) gegenüber v1: jede Stütze ist gleich, solange weder
/// Fuß-Regel (≥ 2,2 · Schaft; bei Schaft 0,9 → 1,98 < 2,0 mm greift sie nicht) noch der Schaft
/// nach Länge greifen; sonst ist ihr Fuß 2,2 · Schaft. Neu sind Querstreben (zwischen Stützen und
/// Raft) und der Raft je Gruppe – bilden alle Füße eine Gruppe und gibt es keine Streben (kurze
/// Stützen, dichtes Feld), ist das ganze Netz wie in v1.
#[test]
fn generated_mesh_identical_to_v1() {
    for (name, m, rot) in [
        ("cube", tm::cube(), [0.0; 3]),
        ("island_hook", tm::island_hook(), [0.0; 3]),
        ("hollow_sphere", tm::hollow_sphere(), [0.0; 3]),
        ("cup", tm::cup(), [180.0, 0.0, 0.0]),
        ("overhang", tm::overhang(), [30.0, 10.0, 0.0]),
    ] {
        let (set, _) = generate(&m, rot, &SupportParams::default(), &Cosmetic::default());
        assert!(!set.supports.is_empty(), "{name}");
        let p = &set.params;
        let (mesh, fr) = print_meshes(&set);
        let mut same = 0;
        for (s, r) in set.supports.iter().zip(&fr.supports) {
            if s.shaft_diameter_mm == p.shaft_diameter_mm {
                let mut one = SupportSet::new(set.rotation_deg, p.clone());
                one.raft = set.raft;
                one.supports.push(s.clone());
                assert_same(&sub_mesh(&mesh, r.faces.clone()), &legacy_parts(&one).0);
                same += 1;
            } else {
                assert!(s.shaft_diameter_mm > p.shaft_diameter_mm && foot_diameter(s) >= 2.2 * s.shaft_diameter_mm - 1e-5);
            }
        }
        assert!(same * 4 >= set.supports.len() * 3, "{name}: {same} von {}", set.supports.len());
        if set.braces.is_empty() && raft_outlines(&set).len() == 1 {
            assert_same(&mesh, &legacy_print_meshes(&set));
        } else {
            // Raft je Gruppe: nie größer als die eine v1-Hülle
            let mut pts = Vec::new();
            for s in set.supports.iter().filter(|s| !s.on_model) {
                let rr = foot_diameter(s) * 0.5 + set.raft.margin_mm;
                pts.extend((0..12).map(|k| {
                    let a = k as f32 / 12.0 * std::f32::consts::TAU;
                    Vector2::new(s.contact[0] + rr * a.cos(), s.contact[1] + rr * a.sin())
                }));
            }
            let one = polygon_area(&convex_hull(pts));
            assert!(raft_area_mm2(&set) <= one + 1e-2, "{name}: {} vs. {one} mm², {} Hüllen", raft_area_mm2(&set), raft_outlines(&set).len());
        }
        // auch nach JSON-Roundtrip
        let back: SupportSet = serde_json::from_str(&serde_json::to_string(&set).unwrap()).unwrap();
        assert_same(&print_meshes(&back).0, &mesh);
    }
}

#[test]
fn json_roundtrip_v2() {
    let m = tm::cube();
    let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
    let (a, b) = (set.supports[0].id, set.supports[1].id);
    set.braces.push(Brace { a, b, z_mm: [-2.0, -1.5], diameter_mm: 0.6 });
    set.supports[0].locked = true;
    set.supports[1].group = Some(3);
    set.rev = 7;
    let js = serde_json::to_string(&set).unwrap();
    let back: SupportSet = serde_json::from_str(&js).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), js);
    assert_eq!(back.version, SUPPORT_SET_VERSION);
    assert_eq!(back.supports, set.supports);
    assert_eq!(back.braces, set.braces);
    assert!(back.supports.iter().all(|s| s.normal.is_some_and(|n| n[2] < 0.0)));
    let v: serde_json::Value = serde_json::from_str(&js).unwrap();
    assert_eq!(v["version"], 2);
}

#[test]
fn face_ranges_cover_mesh() {
    let m = tm::cube();
    let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &Cosmetic::default());
    let (a, b) = (set.supports[0].id, set.supports[1].id);
    set.braces.push(Brace { a, b, z_mm: [-2.0, -2.0], diameter_mm: 0.6 });
    let (mesh, fr) = print_meshes(&set);
    assert_eq!(fr.supports.len(), set.supports.len());
    let mut next = 0;
    for (r, s) in fr.supports.iter().zip(&set.supports) {
        assert_eq!(r.id, s.id);
        assert_eq!(r.faces.start, next);
        assert!(r.faces.end > r.faces.start);
        assert_eq!(fr.support_at(r.faces.start), Some(s.id));
        assert_eq!(fr.support_at(r.faces.end - 1), Some(s.id));
        next = r.faces.end;
    }
    assert_eq!(fr.braces.len(), 1);
    assert_eq!(fr.braces[0].start, next);
    assert!(fr.braces[0].end > next);
    let raft = fr.raft.clone().unwrap();
    assert_eq!(raft.start, fr.braces[0].end);
    assert_eq!(raft.end as usize, mesh.faces.len());
    assert_eq!(fr.support_at(raft.start), None);
    assert_eq!(fr.of(b), Some(fr.supports[1].faces.clone()));
    // Strebe zu gelöschter Stütze verschwindet mit ihr
    set.remove(a);
    assert!(set.braces.is_empty());
}

#[test]
fn user_edits_lock_and_regenerate_keeps_them() {
    let m = tm::cube();
    let c = Cosmetic::default();
    let (mut set, _) = generate(&m, [0.0; 3], &SupportParams::default(), &c);
    let before = set.clone();
    let add = EditOp::Add { x: 0.3, y: 0.4, z: None, tip_diameter_mm: Some(0.5), shaft_diameter_mm: None };
    apply_edits(&m, &mut set, &[add], &c, Actor::User).unwrap();
    let mine = set.supports.last().unwrap().clone();
    assert!(mine.locked && mine.source == Source::Manual);
    assert_eq!(set.rev, before.rev + 1);
    assert_eq!(set.diff(&before), SupportDiff { added: vec![mine.id], ..Default::default() });

    // Verschieben behält ID und Listenplatz
    let moved = set.supports[3].id;
    apply_edits(&m, &mut set, &[EditOp::Move { id: moved, x: 1.1, y: 1.2, z: None }], &c, Actor::User).unwrap();
    assert_eq!(set.supports[3].id, moved);
    assert!(set.supports[3].locked && set.supports[3].source == Source::Overhang);

    let p = SupportParams { spacing_mm: 2.0, ..Default::default() };
    let (re, r) = regenerate(&m, &set, &p, &c);
    assert!(r.unsupported_islands.is_empty());
    for k in set.locked() {
        assert_eq!(re.get(k.id), Some(k), "gesperrte Stütze {} fehlt/verändert", k.id);
    }
    let kept: Vec<u32> = set.locked().map(|s| s.id).collect();
    for s in re.supports.iter().filter(|s| !kept.contains(&s.id)) {
        assert!(s.id >= set.next_id, "IDs nicht wiederverwenden");
        for k in set.locked() {
            assert!((V3::from(s.contact) - V3::from(k.contact)).norm() >= LOCK_RADIUS_MM || s.source == Source::Island);
        }
    }
    assert_eq!(re.rev, set.rev + 1);

    // Entsperren; Assistent sperrt nicht
    let mut e = re.clone();
    apply_edits(&m, &mut e, &[EditOp::SetLocked { ids: kept.clone(), locked: false }], &c, Actor::Assistant).unwrap();
    assert_eq!(e.locked().count(), 0);
    apply_edits(&m, &mut e, &[EditOp::Add { x: -0.3, y: -0.4, z: None, tip_diameter_mm: None, shaft_diameter_mm: None }], &c, Actor::Assistant)
        .unwrap();
    let last = e.supports.last().unwrap();
    assert!(!last.locked && last.source == Source::Assistant);
    let d = e.diff(&re);
    assert_eq!(d.added, vec![last.id]);
    assert_eq!(d.changed.len(), kept.len());
    assert!(d.removed.is_empty());
}
