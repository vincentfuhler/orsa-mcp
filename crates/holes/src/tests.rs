use super::*;
use crate::effects;
use analyze::{AnalysisParams, Cosmetic, NormalCone, PocketKind};
use testmodels as tm;

fn analysis(m: &Mesh, rot: [f32; 3]) -> analyze::Analysis {
    analyze::analyze(m, rot, &AnalysisParams::default(), &Cosmetic::default())
}

/// Vorschläge übernehmen (Modellrahmen) und bohren; Ergebnis wasserdicht.
fn drill_suggested(m: &Mesh, rot: [f32; 3], s: &[HoleSuggestion]) -> (Mesh, Vec<Hole>) {
    let frame = Frame::of(m, rot);
    let holes: Vec<Hole> = s.iter().enumerate().map(|(i, s)| s.to_hole(i as u32 + 1, &frame)).collect();
    let out = drill(m, &holes).unwrap();
    let e = out.edge_report();
    assert!(e.watertight && e.inconsistent_edges == 0, "{e:?}");
    (out, holes)
}

/// Fläche des einbeschriebenen Vielecks des Bohrkörpers (wie [`Hole::cylinder`]).
fn section(h: &Hole) -> f32 {
    let seg = ((std::f32::consts::PI * h.diameter_mm / 0.25).ceil() as u32).clamp(24, 96) as f32;
    let r = h.diameter_mm * 0.5;
    0.5 * seg * r * r * (std::f32::consts::TAU / seg).sin()
}

/// Becher mit Öffnung zur Folie: Saugnapf → ein Belüftungsloch durch den Boden (unten, nach
/// −Z in der Drucklage), danach kein Saugnapf mehr. Volumen kleiner um Bodenstärke × Querschnitt.
#[test]
fn cup_suction_vent_removes_cup() {
    let m = tm::cup();
    let a = analysis(&m, [0.0; 3]);
    assert_eq!(a.suction_cups.len(), 1);
    let s = suggest_holes(&m, [0.0; 3], &a, &Cosmetic::default());
    assert_eq!(s.len(), 1, "{s:#?}");
    let h = &s[0];
    assert_eq!((h.purpose, h.zone.kind), (HolePurpose::Vent, PocketKind::SuctionCup));
    assert_eq!(h.side, "unten");
    assert!((2.0..=3.0).contains(&h.diameter_mm));
    assert!(h.at_mm[2].abs() < 0.05 && V3::from(h.at_mm).xy().norm() < 1.0, "{h:?}");
    assert!((h.wall_mm - 2.0).abs() < 0.2, "{h:?}");
    let (out, holes) = drill_suggested(&m, [0.0; 3], &s);
    let removed = m.volume() - out.volume();
    let expect = section(&holes[0]) * 2.0;
    assert!((removed - expect).abs() / expect < 0.03, "{removed} vs {expect}");
    let b = analysis(&out, [0.0; 3]);
    assert!(b.suction_cups.is_empty(), "{:?}", b.suction_cups);
}

/// Becher kopfüber (Öffnung zur Platte): Harzfalle → Ablauf durch den Becherboden, der in
/// Drucklage oben (plattenfern) liegt; danach keine Harzfalle mehr.
#[test]
fn cup_down_trap_drain_removes_trap() {
    let m = tm::cup();
    let rot = [180.0, 0.0, 0.0];
    let a = analysis(&m, rot);
    assert_eq!(a.resin_traps.len(), 1, "{:?}", a.resin_traps);
    let s = suggest_holes(&m, rot, &a, &Cosmetic::default());
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_eq!((s[0].purpose, s[0].zone.kind), (HolePurpose::Drain, PocketKind::ResinTrap));
    assert_eq!(s[0].side, "oben");
    let (out, _) = drill_suggested(&m, rot, &s);
    let b = analysis(&out, rot);
    assert!(b.resin_traps.is_empty(), "{:?}", b.resin_traps);
    assert!(b.suction_cups.is_empty() && b.closed_cavities.is_empty());
}

/// Hohlkugel: zwei Löcher (Belüftung unten nahe der Platte, Ablauf oben), weit auseinander;
/// danach weder Hohlraum noch Saugnapf noch Harzfalle.
#[test]
fn hollow_sphere_two_holes_open_cavity() {
    let m = tm::hollow_sphere();
    let a = analysis(&m, [0.0; 3]);
    assert_eq!(a.closed_cavities.len(), 1);
    let s = suggest_holes(&m, [0.0; 3], &a, &Cosmetic::default());
    assert_eq!(s.len(), 2, "{s:#?}");
    let vent = s.iter().find(|h| h.purpose == HolePurpose::Vent).unwrap();
    let drain = s.iter().find(|h| h.purpose == HolePurpose::Drain).unwrap();
    assert!(s.iter().all(|h| h.zone.kind == PocketKind::ClosedCavity));
    assert!(vent.at_mm[2] < 1.0 && drain.at_mm[2] > 29.0, "{vent:?} {drain:?}");
    let (out, holes) = drill_suggested(&m, [0.0; 3], &s);
    let removed = m.volume() - out.volume();
    let expect: f32 = holes.iter().map(|h| section(h) * 2.0).sum();
    assert!((removed - expect).abs() / expect < 0.1, "{removed} vs {expect}");
    let b = analysis(&out, [0.0; 3]);
    assert!(b.closed_cavities.is_empty(), "{:?}", b.closed_cavities);
    assert!(b.suction_cups.is_empty() && b.resin_traps.is_empty(), "{:?} {:?}", b.suction_cups, b.resin_traps);
}

/// Sichtflächen meiden: Ist die Unterseite des Bechers Sichtfläche, geht die Belüftung durch
/// die Seitenwand am Muldenboden – und der Saugnapf ist trotzdem weg.
#[test]
fn avoids_cosmetic_faces() {
    let m = tm::cup();
    let cosmetic = Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, -1.0], angle_deg: 30.0 }], faces: vec![] };
    let a = analysis(&m, [0.0; 3]);
    let s = suggest_holes(&m, [0.0; 3], &a, &cosmetic);
    assert_eq!(s.len(), 1, "{s:#?}");
    assert_ne!(s[0].side, "unten", "{:?}", s[0]);
    assert!(s[0].dir[2].abs() < 0.5, "{:?}", s[0]);
    let (out, holes) = drill_suggested(&m, [0.0; 3], &s);
    // keine Öffnung auf der Sichtfläche: der Boden ist unversehrt
    let mask = cosmetic.mask(&m);
    for (i, f) in mask.iter().enumerate().filter(|(_, f)| **f) {
        let c = m.tri(i).iter().fold(V3::zeros(), |s, v| s + v) / 3.0;
        assert!(!holes[0].contains(c, 0.0), "Sichtfläche {i} ({f}) im Loch");
    }
    let b = analysis(&out, [0.0; 3]);
    assert!(b.suction_cups.is_empty(), "{:?}", b.suction_cups);
}

/// Herkunft: unberührte Dreiecke behalten ihr Eingabedreieck, die Lochwand ist neu; ohne
/// Löcher bleibt das Netz gleich.
#[test]
fn drill_keeps_face_origin() {
    let m = tm::tray(40.0, 30.0, 10.0, 2.0);
    let h = Hole { id: 1, at_mm: [20.0, 15.0, 0.0], dir: [0.0, 0.0, 1.0], diameter_mm: 2.5, depth_mm: 3.0, purpose: HolePurpose::Vent };
    let (out, origin) = drill_mapped(&m, std::slice::from_ref(&h)).unwrap();
    assert_eq!(origin.len(), out.faces.len());
    assert!(origin.contains(&NEW_FACE));
    for (i, &o) in origin.iter().enumerate().filter(|(_, o)| **o != NEW_FACE) {
        // gleiche Ebene wie das Eingabedreieck
        let (n0, n1) = (m.normal(o as usize), out.normal(i));
        assert!(n0.dot(&n1) > 0.999, "Dreieck {i} ← {o}");
    }
    let (same, id) = drill_mapped(&m, &[]).unwrap();
    assert_eq!((same.faces.len(), id.len()), (m.faces.len(), m.faces.len()));
    // Rahmen: Analyse ↔ Modell
    let f = Frame::of(&m, [30.0, -20.0, 75.0]);
    let back = f.hole_to_model(&f.hole_to_analysis(&h));
    assert!((V3::from(back.at_mm) - V3::from(h.at_mm)).norm() < 1e-3 && (V3::from(back.dir) - V3::from(h.dir)).norm() < 1e-4);
    assert!(h.contains(V3::new(20.5, 15.0, 1.0), 0.0) && !h.contains(V3::new(23.0, 15.0, 1.0), 0.0));
    // offenes Netz: Fehler statt kaputtem Ergebnis
    let mut open = m.clone();
    open.faces.pop();
    assert!(drill(&open, std::slice::from_ref(&h)).is_err());
}

/// Vorher/Nachher: Vorschau auf einer Kopie (Netz unverändert) und Text für die Karte.
#[test]
fn preview_effects_cup_down() {
    let m = tm::cup();
    let rot = [180.0, 0.0, 0.0];
    let a = analysis(&m, rot);
    let s = suggest_holes(&m, rot, &a, &Cosmetic::default());
    assert_eq!(s[0].diameter_mm, DEFAULT_DIAMETER_MM);
    let frame = Frame::of(&m, rot);
    let holes = vec![s[0].to_hole(1, &frame)];
    let faces = m.faces.len();
    let (eff, after) = preview_effects(&m, rot, &holes, &a, &Cosmetic::default()).unwrap();
    assert_eq!(m.faces.len(), faces, "Vorschau ändert das Netz nicht");
    assert!(after.resin_traps.is_empty());
    assert_eq!(eff.len(), 1, "{eff:#?}");
    let e = &eff[0];
    assert!(e.fixed() && e.holes == vec![1], "{e:?}");
    assert!(e.preview_text.starts_with("Harzfalle ") && e.preview_text.ends_with("mm³ → keine"), "{}", e.preview_text);
    assert_eq!(e.result_text, "Harzfalle behoben – 1 Loch Ø 3 mm");
    // Hohlkugel nur mit Belüftung: Hohlraum wird zur Harzfalle (Rest)
    let m = tm::hollow_sphere();
    let a = analysis(&m, [0.0; 3]);
    let s = suggest_holes(&m, [0.0; 3], &a, &Cosmetic::default());
    let vent = s.iter().find(|h| h.purpose == HolePurpose::Vent).unwrap();
    let (eff, _) = preview_effects(&m, [0.0; 3], &[vent.to_hole(1, &Frame::of(&m, [0.0; 3]))], &a, &Cosmetic::default()).unwrap();
    let cav = eff.iter().find(|e| e.kind == PocketKind::ClosedCavity).expect("Hohlraum");
    assert_eq!(cav.after.map(|x| x.0), Some(PocketKind::ResinTrap), "{cav:?}");
    assert!(cav.result_text.contains("Loch zu klein?") && cav.preview_text.contains("→ Harzfalle"), "{cav:?}");
    assert_eq!(effects::de(2510.4), "2.510");
    // zu dünnes Loch (Ø 0,5): die Harzfalle bleibt, „Loch zu klein?“
    let m = tm::cup();
    let a = analysis(&m, rot);
    let s = suggest_holes(&m, rot, &a, &Cosmetic::default());
    let thin = Hole { diameter_mm: 0.5, ..s[0].to_hole(1, &Frame::of(&m, rot)) };
    let (eff, _) = preview_effects(&m, rot, &[thin], &a, &Cosmetic::default()).unwrap();
    let e = eff.iter().find(|e| e.kind == PocketKind::ResinTrap).expect("Harzfalle");
    assert!(!e.fixed() && e.result_text.ends_with("– Loch zu klein?"), "{e:?}");
}

/// Wie ORSA beim Hover: Strahl von `from` in Richtung `dir` auf das Modell in Drucklage `rot`;
/// erster Treffer als Ort und Flächennormale im Analyse-Rahmen.
fn pick(m: &Mesh, rot: [f32; 3], from: V3, dir: V3) -> (V3, V3) {
    let (o, _) = m.oriented(rot);
    let idx = meshkit::rays::LineIndex::new(&o);
    let h = idx.hits(from, dir).into_iter().find(|h| h.t > 0.0).expect("Treffer");
    (from + dir.normalize() * h.t, o.normal(h.face as usize))
}

/// Klick auf den Becherboden (dahinter das offene Innere): Loch durch den Boden, Tiefe =
/// Bodenstärke + Überstand; gebohrt verschwindet der Saugnapf. Modellrahmen-Variante gleich.
#[test]
fn hole_at_cup_bottom() {
    let m = tm::cup();
    let (p, n) = pick(&m, [0.0; 3], V3::new(0.4, 0.3, -5.0), V3::z());
    let spot = hole_at(&m, [0.0; 3], p, n, 3.0, &Cosmetic::default()).unwrap();
    let h = &spot.hole;
    assert!((h.depth_mm - 3.0).abs() < 0.05 && (spot.wall_mm - 2.0).abs() < 0.05, "{spot:?}");
    assert_eq!((h.purpose, spot.side.as_str(), h.diameter_mm), (HolePurpose::Vent, "unten", 3.0));
    assert!((V3::from(h.dir) - V3::z()).norm() < 1e-4 && h.at_mm[2].abs() < 1e-3, "{h:?}");
    let probe = HoleProbe::new(&m, [0.0; 3], &Cosmetic::default());
    let f = probe.frame();
    let same = probe.hole_at_model(f.to_model(p), f.r.inverse() * n, 3.0).unwrap();
    assert!((V3::from(same.hole.at_mm) - V3::from(h.at_mm)).norm() < 1e-4);
    // auf der Platte gedruckt: Öffnung zugedeckt
    let on_plate = HoleProbe::new(&m, [0.0; 3], &Cosmetic::default()).on_plate(true);
    assert_eq!(on_plate.hole_at(p, n, 3.0), Err(HoleReject::Blocked));
    let out = drill(&m, &[Hole { id: 1, ..h.clone() }]).unwrap();
    assert!(analysis(&out, [0.0; 3]).suction_cups.is_empty());
    // kopfüber: Boden oben, Ablauf
    let rot = [180.0, 0.0, 0.0];
    let (p, n) = pick(&m, rot, V3::new(0.4, 0.3, 50.0), -V3::z());
    let spot = hole_at(&m, rot, p, n, 3.0, &Cosmetic::default()).unwrap();
    assert_eq!((spot.hole.purpose, spot.side.as_str()), (HolePurpose::Drain, "oben"));
    assert!((spot.hole.depth_mm - 3.0).abs() < 0.05, "{spot:?}");
}

/// Klick oben auf den Becherrand (Wand 2 mm): der Zylinder liefe längs in der Wand – abgelehnt,
/// auch mit kleinstem Durchmesser.
#[test]
fn hole_at_cup_rim_rejected() {
    let m = tm::cup();
    let (p, n) = pick(&m, [0.0; 3], V3::new(11.0, 0.3, 30.0), -V3::z());
    assert!(n.z > 0.99 && (p.z - 20.0).abs() < 1e-3, "{p:?} {n:?}");
    for d in [1.5, 3.0, 8.0] {
        let r = hole_at(&m, [0.0; 3], p, n, d, &Cosmetic::default());
        assert_eq!(r, Err(HoleReject::RimTooNarrow), "Ø {d}");
    }
    assert!(HoleReject::RimTooNarrow.text().contains("zu wenig Wand"));
}

/// Klick auf die Außenwand: Loch quer durch die Wand ins Innere (Ende im Hohlraum); zu großer
/// Durchmesser nahe dem Rand abgelehnt; zu kleiner ebenso; nicht auf der Fläche ebenso.
#[test]
fn hole_at_cup_side_wall() {
    let m = tm::cup();
    let (p, n) = pick(&m, [0.0; 3], V3::new(30.0, 0.5, 10.0), -V3::x());
    let spot = hole_at(&m, [0.0; 3], p, n, 3.0, &Cosmetic::default()).unwrap();
    let h = &spot.hole;
    assert!((spot.wall_mm - 2.0).abs() < 0.1 && (h.depth_mm - spot.wall_mm - OVERSHOOT_MM).abs() < 1e-4, "{spot:?}");
    assert_eq!(spot.side, "rechts");
    let end = V3::from(h.at_mm) + V3::from(h.dir) * h.depth_mm;
    assert!(end.xy().norm() < 10.0 && end.xy().norm() > 8.0, "Ende im Inneren: {end:?}");
    let out = drill(&m, &[Hole { id: 1, ..h.clone() }]).unwrap();
    let removed = m.volume() - out.volume();
    assert!(removed > 0.8 * section(h) * 2.0 && removed < 1.3 * section(h) * 2.0, "{removed}");
    // nahe dem Rand: Ø 3 passt, Ø 8 nicht
    let (p, n) = pick(&m, [0.0; 3], V3::new(30.0, 0.5, 16.0), -V3::x());
    assert!(hole_at(&m, [0.0; 3], p, n, 3.0, &Cosmetic::default()).is_ok());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 8.0, &Cosmetic::default()), Err(HoleReject::RimTooNarrow));
    // Durchmesser begrenzt bzw. zu klein
    let big = hole_at(&m, [0.0; 3], V3::new(0.4, 0.3, 0.0), -V3::z(), 20.0, &Cosmetic::default()).unwrap();
    assert_eq!(big.hole.diameter_mm, *DIAMETER_RANGE.end());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 1.0, &Cosmetic::default()), Err(HoleReject::TooSmall));
    // Punkt in der Luft bzw. Normale nach innen
    assert_eq!(hole_at(&m, [0.0; 3], p + n * 2.0, n, 3.0, &Cosmetic::default()), Err(HoleReject::NotOnSurface));
    assert_eq!(hole_at(&m, [0.0; 3], p, -n, 3.0, &Cosmetic::default()), Err(HoleReject::NotOnSurface));
}

/// Volles Material (Würfel 20 mm, Analyse-Rahmen XY-zentriert): keine Mulde erreichbar – Wand zu dick. Spalt direkt hinter
/// der Wand: kein Hohlraum.
#[test]
fn hole_at_thick_or_no_cavity() {
    let m = tm::cube();
    let (p, n) = pick(&m, [0.0; 3], V3::new(0.3, 0.2, 50.0), -V3::z());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 3.0, &Cosmetic::default()), Err(HoleReject::TooLong));
    // zwei Platten (2 mm) mit 1 mm Spalt: hinter der ersten Wand kein Raum zum Abfließen
    let mut m = meshkit::primitives::cuboid(V3::zeros(), V3::new(20.0, 20.0, 2.0));
    m.append(&meshkit::primitives::cuboid(V3::new(0.0, 0.0, 3.0), V3::new(20.0, 20.0, 5.0)));
    let (p, n) = pick(&m, [0.0; 3], V3::new(0.3, 0.2, -5.0), V3::z());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 3.0, &Cosmetic::default()), Err(HoleReject::NoCavity));
}

/// Sichtflächen: Öffnung auf der Sichtfläche abgelehnt; daneben (Seitenwand) erlaubt, aber nicht,
/// wenn der Ring um die Öffnung auf die Sichtfläche reicht.
#[test]
fn hole_at_cosmetic_rejected() {
    let m = tm::cup();
    let cosmetic = Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, -1.0], angle_deg: 30.0 }], faces: vec![] };
    let (p, n) = pick(&m, [0.0; 3], V3::new(0.4, 0.3, -5.0), V3::z());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 3.0, &cosmetic), Err(HoleReject::Cosmetic));
    let (p, n) = pick(&m, [0.0; 3], V3::new(30.0, 0.5, 10.0), -V3::x());
    assert!(hole_at(&m, [0.0; 3], p, n, 3.0, &cosmetic).is_ok());
    // Seitenwand als Sichtfläche (Kegel +X): Öffnung dort abgelehnt
    let side = Cosmetic { cones: vec![NormalCone { dir: [1.0, 0.0, 0.0], angle_deg: 20.0 }], faces: vec![] };
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 3.0, &side), Err(HoleReject::Cosmetic));
    // nur ein Nachbardreieck markiert: der Ring reicht hinein
    let probe = HoleProbe::new(&m, [0.0; 3], &Cosmetic::default());
    let (o, _) = m.oriented([0.0; 3]);
    let idx = meshkit::rays::LineIndex::new(&o);
    let up = p + V3::z() * 2.5;
    let face = idx.hits(up + n * 5.0, -n).into_iter().find(|h| h.entering).unwrap().face;
    let one = Cosmetic { cones: vec![], faces: vec![face] };
    assert!(probe.hole_at(p, n, 3.0).is_ok());
    assert_eq!(hole_at(&m, [0.0; 3], p, n, 3.0, &one), Err(HoleReject::Cosmetic));
}

/// Hover-tauglich: Index einmal bauen, dann je Abfrage wenige Strahlen (Kugel ~130k Dreiecke).
#[test]
fn hole_probe_is_fast() {
    let m = meshkit::primitives::sphere(V3::new(0.0, 0.0, 30.0), 30.0, 360);
    let t0 = std::time::Instant::now();
    let probe = HoleProbe::new(&m, [10.0, 0.0, 0.0], &Cosmetic::default());
    let build = t0.elapsed();
    let (o, _) = m.oriented([10.0, 0.0, 0.0]);
    let idx = meshkit::rays::LineIndex::new(&o);
    let from = V3::new(3.1, 2.7, 100.0);
    let h = idx.hits(from, -V3::z()).into_iter().rev().find(|h| h.entering).unwrap();
    let (p, n) = (from - V3::z() * h.t, o.normal(h.face as usize));
    let t1 = std::time::Instant::now();
    let n_q = 100;
    for _ in 0..n_q {
        assert_eq!(probe.hole_at(p, n, 3.0), Err(HoleReject::TooLong));
    }
    let per = t1.elapsed() / n_q;
    eprintln!("{} Dreiecke: Index {build:?}, je Abfrage {per:?}", m.faces.len());
    assert!(per < std::time::Duration::from_millis(5), "{per:?}");
}
