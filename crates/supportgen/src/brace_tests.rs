//! Tests Konzept B4 an einer flachen Schale (Tablett, selbst erzeugt) in gekippter Lage:
//! Fuß ≥ 2,2 · Schaft, lange Stützen mit Querstreben oder dickerem Schaft, Streben außerhalb des
//! Modells, sparsames Streben-Schema, Raft je Gruppe, Risiko „lange Stützen“, Regeln auch nach
//! `apply_edits`.

use crate::braces::{BRACE_NEIGHBOR_MM, BRACE_PITCH_MM, free_lengths, near_model};
use crate::*;
use analyze::raster::rasterize;
use nalgebra::Vector2;
use std::collections::HashSet;

/// Lage A aus einem Testlauf (tray.stl, 95 Stützen, Stützen bis 97 mm).
const LAGE_A: [f32; 3] = [43.5, 13.7, 5.5];

/// Tablett 60 × 40 × 12 mm (Wand 2 mm) – in Lage A Stützen bis ~45 mm.
fn tray() -> Mesh {
    testmodels::tray(60.0, 40.0, 12.0, 2.0)
}

/// Raft wie bis Geometrie v1: eine Hülle um alle Pads.
fn single_hull_area(set: &SupportSet) -> f32 {
    let mut pts = Vec::new();
    for s in set.supports.iter().filter(|s| !s.on_model) {
        let rr = foot_diameter(s) * 0.5 + set.raft.margin_mm;
        for k in 0..12 {
            let a = k as f32 / 12.0 * std::f32::consts::TAU;
            pts.push(Vector2::new(s.contact[0] + rr * a.cos(), s.contact[1] + rr * a.sin()));
        }
    }
    polygon_area(&convex_hull(pts))
}

fn xy_dist(a: &Support, b: &Support) -> f32 {
    ((a.contact[0] - b.contact[0]).powi(2) + (a.contact[1] - b.contact[1]).powi(2)).sqrt()
}

#[test]
fn tilted_tray_follows_length_rules() {
    let m = tray();
    let p = SupportParams::default();
    let (set, r) = generate(&m, LAGE_A, &p, &Cosmetic::default());
    assert!(r.unsupported_islands.is_empty(), "{:?}", r.unsupported_islands);
    assert!(r.max_support_length_mm > 40.0, "{}", r.max_support_length_mm);

    // Fuß ≥ max(2,0; 2,2 · Schaft) überall – in den Daten und so, wie gedruckt wird
    for s in set.supports.iter().filter(|s| !s.on_model) {
        assert!(s.base_diameter_mm >= 2.0 && s.base_diameter_mm >= 2.2 * s.shaft_diameter_mm - 1e-5, "{s:?}");
        assert_eq!(foot_diameter(s), s.base_diameter_mm);
    }

    // Lange Stützen: verstrebt oder Schaft nach Schlankheit; λ ≤ λ_max für alle
    let braced: HashSet<u32> = set.braces.iter().flat_map(|b| [b.a, b.b]).collect();
    let mut long = 0;
    for (s, l) in set.supports.iter().zip(free_lengths(&set)) {
        assert!(l / s.shaft_diameter_mm <= p.slenderness_max + 1e-3, "λ = {} bei Stütze {}", l / s.shaft_diameter_mm, s.id);
        if s.length_mm() > p.brace_min_length_mm {
            long += 1;
            assert!(
                braced.contains(&s.id) || s.shaft_diameter_mm >= s.length_mm() / p.slenderness_max - 1e-4,
                "Stütze {} ({} mm) weder verstrebt noch dicker",
                s.id,
                s.length_mm()
            );
        }
    }
    assert!(long > 50, "{long} lange Stützen");
    assert!(braced.len() * 10 >= long * 9, "nur {} von {long} langen Stützen verstrebt", braced.len());

    // Streben: Nachbarn 2–8 mm, Felder 8 mm hoch (≥ 45° steil), Enden im Schaft
    assert!(!set.braces.is_empty());
    for b in &set.braces {
        let (sa, sb) = (set.get(b.a).unwrap(), set.get(b.b).unwrap());
        let d = xy_dist(sa, sb);
        assert!((BRACE_NEIGHBOR_MM[0]..=BRACE_NEIGHBOR_MM[1]).contains(&d), "{d}");
        let dz = (b.z_mm[0] - b.z_mm[1]).abs();
        assert!((dz - BRACE_PITCH_MM).abs() < 1e-3 && dz >= d);
        assert!(b.z_mm[0] > sa.landing[2] && b.z_mm[0] < sa.contact[2] - p.tip_length_mm);
        assert!(b.z_mm[1] > sb.landing[2] && b.z_mm[1] < sb.contact[2] - p.tip_length_mm);
    }

    // sparsam: Zickzack (je Paar und Feld eine Diagonale), höchstens 1,5 × lange Stützen × Felder/2
    let mut fields = HashSet::new();
    for b in &set.braces {
        let key = (b.a.min(b.b), b.a.max(b.b), (b.z_mm[0].min(b.z_mm[1]) * 100.0).round() as i64);
        assert!(fields.insert(key), "zwei Streben im selben Feld: {b:?}");
    }
    let half_fields: f32 = set.supports.iter().filter(|s| s.length_mm() > p.brace_min_length_mm).map(|s| s.length_mm() / BRACE_PITCH_MM / 2.0).sum();
    assert!((set.braces.len() as f32) <= 1.5 * half_fields, "{} Streben, Richtwert {}", set.braces.len(), 1.5 * half_fields);

    // keine Strebe im Modell (feines Raster, ohne Sicherheitsabstand)
    let (mo, _) = m.oriented(LAGE_A);
    let g = rasterize(&mo, 0.15, 0.15, 2);
    for b in &set.braces {
        let (sa, sb) = (set.get(b.a).unwrap(), set.get(b.b).unwrap());
        let pa = V3::new(sa.contact[0], sa.contact[1], b.z_mm[0]);
        let pb = V3::new(sb.contact[0], sb.contact[1], b.z_mm[1]);
        assert!(!near_model(&g, pa, pb, b.diameter_mm * 0.5), "Strebe {}–{} schneidet das Modell", b.a, b.b);
    }

    // Report und Raft
    assert_eq!(r.brace_count, set.braces.len());
    assert!((r.raft_area_mm2 - raft_area_mm2(&set)).abs() < 1e-3);
    assert!(r.raft_area_mm2 <= single_hull_area(&set) + 1e-2);

    // Risikokarte: keine Schlankheit mehr, lange Stützen (40–60 mm) gelb mit Alltagstext
    let map = risks_full(&m, &set, &r, &RiskThresholds::default());
    assert!(!map.zones.iter().any(|z| z.kind == RiskKind::Slender), "{:#?}", map.zones);
    let z = map.zones.iter().find(|z| z.kind == RiskKind::LongSupport).expect("lange Stützen");
    assert_eq!(z.level, Level::Yellow);
    assert!(z.text.starts_with("Stützen bis ") && z.text.ends_with("mm lang – flacher kippen"), "{}", z.text);
    assert_eq!(z.fix, Fix::Tilt);
}

/// Steil gekippte Schale: Stützen in zwei getrennten Feldern → zwei Raft-Hüllen, deutlich
/// kleiner als eine Hülle um alle Füße.
#[test]
fn tilted_tray_raft_per_group() {
    let (set, r) = generate(&tray(), [70.0, 20.0, 0.0], &SupportParams::default(), &Cosmetic::default());
    assert!(r.unsupported_islands.is_empty());
    assert!(raft_outlines(&set).len() >= 2);
    let one = single_hull_area(&set);
    assert!(r.raft_area_mm2 < 0.85 * one, "{} vs. {one} mm²", r.raft_area_mm2);
}

fn raft_support(x: f32, y: f32, z: f32) -> Support {
    Support {
        id: 0,
        contact: [x, y, z],
        normal: None,
        landing: [x, y, -5.0],
        on_model: false,
        tip_diameter_mm: 0.35,
        shaft_diameter_mm: 0.9,
        base_diameter_mm: 2.0,
        source: Source::Overhang,
        cosmetic: false,
        locked: false,
        group: None,
    }
}

/// Verteilte Ecken (wie das Tablett in Lage A: hohe Ecken weit auseinander) und ein einzelner
/// Fuß: je Gruppe eine Hülle, einzelner Fuß = rundes Pad, kein Teppich über die Grundfläche.
#[test]
fn raft_hugs_distributed_feet() {
    let mut set = SupportSet::new([0.0; 3], SupportParams::default());
    for (cx, cy) in [(-40.0, -30.0), (40.0, -30.0), (40.0, 30.0), (-40.0, 30.0)] {
        for (dx, dy) in [(0.0, 0.0), (2.5, 0.0), (1.25, 2.2)] {
            set.push(raft_support(cx + dx, cy + dy, 20.0));
        }
    }
    set.push(raft_support(0.0, 0.0, 20.0));
    let hulls = raft_outlines(&set);
    assert_eq!(hulls.len(), 5);
    let rr = 1.0 + set.raft.margin_mm;
    let pad = polygon_area(hulls.last().unwrap());
    assert!((pad - 3.0 * rr * rr).abs() < 1e-3, "12-Eck: {pad}");
    let area = raft_area_mm2(&set);
    let bbox = (80.0 + 2.5 + 2.0 * rr) * (60.0 + 2.2 + 2.0 * rr);
    assert!(area < 0.05 * bbox, "{area} von {bbox} mm²");
    assert!(area < 0.05 * single_hull_area(&set));

    // L aus zwei Reihen (2,5 mm Raster): die Ecke wird nicht zur Dreiecksplatte gefüllt
    let mut l = SupportSet::new([0.0; 3], SupportParams::default());
    for i in 0..13 {
        l.push(raft_support(i as f32 * 2.5, 0.0, 20.0));
    }
    for i in 1..13 {
        l.push(raft_support(0.0, i as f32 * 2.5, 20.0));
    }
    assert!(raft_outlines(&l).len() >= 2);
    let (area, one) = (raft_area_mm2(&l), single_hull_area(&l));
    assert!(area < 0.6 * one, "{area} vs. {one} mm²");

    // gerade Reihe und dichtes Feld bleiben eine Platte
    let mut row = SupportSet::new([0.0; 3], SupportParams::default());
    for i in 0..13 {
        row.push(raft_support(i as f32 * 2.5, 0.0, 20.0));
    }
    assert_eq!(raft_outlines(&row).len(), 1);
    let mut field = SupportSet::new([0.0; 3], SupportParams::default());
    for i in 0..8 {
        for j in 0..8 {
            field.push(raft_support(i as f32 * 2.5 + (j % 2) as f32 * 1.25, j as f32 * 2.2, 20.0));
        }
    }
    assert_eq!(raft_outlines(&field).len(), 1);
}

/// Fuß-Regel in der Geometrie, auch für Daten ohne sie (Claude-Edit, alter Stand).
#[test]
fn foot_never_narrower_than_shaft_in_geometry() {
    let mut set = SupportSet::new([0.0; 3], SupportParams::default());
    let mut s = raft_support(0.0, 0.0, 30.0);
    s.shaft_diameter_mm = 3.1; // Fuß bleibt in den Daten 2,0 (wie nach SetSize vor v2)
    set.push(s);
    let (mesh, fr) = print_meshes(&set);
    let r = &fr.supports[0].faces;
    let z_foot = set.raft.thickness_mm - 0.2;
    let foot_r = mesh.faces[r.start as usize..r.end as usize]
        .iter()
        .flatten()
        .map(|&i| mesh.vertices[i as usize])
        .filter(|v| (v.z - z_foot).abs() < 1e-4)
        .map(|v| (v.x * v.x + v.y * v.y).sqrt())
        .fold(0.0, f32::max);
    assert!((foot_r - 2.2 * 3.1 * 0.5).abs() < 1e-3, "Fuß-Radius {foot_r}");
}

/// Bearbeiten: Streben werden neu erzeugt, IDs bleiben, `SetSize` darf dicker, nie dünner als
/// die Regel; ohne Nachbarn wird der Schaft nach λ dicker.
#[test]
fn edits_keep_length_rules() {
    let m = tray();
    let c = Cosmetic::default();
    let p = SupportParams::default();
    let (mut set, _) = generate(&m, LAGE_A, &p, &c);
    let longest = |set: &SupportSet| {
        set.supports.iter().filter(|s| !s.on_model).max_by(|a, b| a.length_mm().total_cmp(&b.length_mm())).unwrap().id
    };
    let id = longest(&set);
    assert!(set.braces.iter().any(|b| b.a == id || b.b == id));

    // Claude verdickt auf 3,1 mm: bleibt so, Fuß folgt (6,82 mm)
    let op = EditOp::SetSize { ids: vec![id], tip_diameter_mm: None, shaft_diameter_mm: Some(3.1) };
    apply_edits(&m, &mut set, &[op], &c, Actor::Assistant).unwrap();
    let s = set.get(id).unwrap();
    assert!((s.shaft_diameter_mm - 3.1).abs() < 1e-6 && (s.base_diameter_mm - 6.82).abs() < 1e-4, "{s:?}");

    // dünner als die Regel geht nicht
    let op = EditOp::SetSize { ids: vec![id], tip_diameter_mm: None, shaft_diameter_mm: Some(0.1) };
    apply_edits(&m, &mut set, &[op], &c, Actor::Assistant).unwrap();
    let i = set.supports.iter().position(|s| s.id == id).unwrap();
    let l = free_lengths(&set)[i];
    let s = &set.supports[i];
    assert!(s.shaft_diameter_mm >= 0.1 && l / s.shaft_diameter_mm <= p.slenderness_max + 1e-3, "{s:?}, L_eff {l}");

    // Nachbarn bis 8 mm entfernen → keine Strebe mehr, Schaft nach λ, übrige IDs unverändert
    let gone: Vec<u32> = set.supports.iter().filter(|o| o.id != id && xy_dist(o, s) <= 8.5).map(|o| o.id).collect();
    let keep: Vec<u32> = set.supports.iter().map(|s| s.id).filter(|i| !gone.contains(i)).collect();
    let ops: Vec<EditOp> = gone.iter().map(|&id| EditOp::Remove { id }).collect();
    apply_edits(&m, &mut set, &ops, &c, Actor::Assistant).unwrap();
    assert_eq!(set.supports.iter().map(|s| s.id).collect::<Vec<_>>(), keep);
    assert!(!set.braces.iter().any(|b| b.a == id || b.b == id));
    assert!(set.braces.iter().all(|b| set.get(b.a).is_some() && set.get(b.b).is_some()));
    let s = set.get(id).unwrap();
    assert!(s.shaft_diameter_mm >= s.length_mm() / p.slenderness_max - 1e-4, "{s:?}");
    assert!(s.base_diameter_mm >= 2.2 * s.shaft_diameter_mm - 1e-5);
}

