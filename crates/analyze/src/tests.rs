use super::*;
use testmodels as tm;

fn run(m: &Mesh, rot: [f32; 3], on_plate: bool) -> Analysis {
    let p = AnalysisParams { voxel_mm: Some(0.25), on_plate, ..Default::default() };
    analyze(m, rot, &p, &Cosmetic::default())
}

#[test]
fn cube_on_plate_is_clean() {
    let a = run(&tm::cube(), [0.0; 3], true);
    assert_eq!(a.islands.count, 0);
    assert!(a.overhang.area_mm2 < 1e-3);
    assert!(a.suction_cups.is_empty() && a.resin_traps.is_empty() && a.closed_cavities.is_empty());
    assert!((a.cross_section.max_area_mm2 - 400.0).abs() < 5.0, "{:?}", a.cross_section.max_area_mm2);
}

#[test]
fn cube_lifted_has_bottom_island() {
    let a = run(&tm::cube(), [0.0; 3], false);
    assert_eq!(a.islands.count, 1);
    assert!((a.overhang.area_mm2 - 400.0).abs() < 1.0);
}

#[test]
fn overhang_part() {
    let a = run(&tm::overhang(), [0.0; 3], true);
    // 12×10 mm waagrechte Decke; die 45°-Schräge liegt über der 40°-Grenze
    assert!((a.overhang.area_mm2 - 120.0).abs() < 1.0, "{}", a.overhang.area_mm2);
    assert_eq!(a.islands.count, 0, "Decke hängt seitlich an der Schräge, keine Insel");
}

#[test]
fn island_hook_detected() {
    let a = run(&tm::island_hook(), [0.0; 3], true);
    assert_eq!(a.islands.count, 1, "{:?}", a.islands);
    let i = &a.islands.items[0];
    assert!((i.z_mm - 14.0).abs() < 0.3, "{}", i.z_mm);
    assert!((i.area_mm2 - 32.0).abs() < 3.0, "Zahn 4×8 mm: {}", i.area_mm2);
}

#[test]
fn hollow_sphere_cavity_and_suction() {
    let a = run(&tm::hollow_sphere(), [0.0; 3], false);
    assert_eq!(a.closed_cavities.len(), 1, "{:?}", a.closed_cavities);
    let v = a.closed_cavities[0].volume_mm3;
    let expect = 4.0 / 3.0 * std::f32::consts::PI * 13f32.powi(3);
    assert!((v - expect).abs() / expect < 0.08, "{v} vs {expect}");
    assert!(!a.suction_cups.is_empty() && a.suction_cups[0].becomes_closed);
    assert!(a.resin_traps.is_empty(), "Hohlraum zählt nicht doppelt als Falle");
}

#[test]
fn cup_up_is_suction_cup() {
    let a = run(&tm::cup(), [0.0; 3], false);
    assert_eq!(a.suction_cups.len(), 1, "{:?}", a.suction_cups);
    let c = &a.suction_cups[0];
    assert!(!c.becomes_closed);
    assert!((c.max_area_mm2 - 314.0).abs() < 15.0, "{}", c.max_area_mm2);
    assert!(a.resin_traps.is_empty(), "{:?}", a.resin_traps);
    assert!(a.closed_cavities.is_empty());
}

#[test]
fn cup_down_lifted_is_resin_trap() {
    let a = run(&tm::cup(), [180.0, 0.0, 0.0], false);
    assert!(a.suction_cups.is_empty(), "{:?}", a.suction_cups);
    assert_eq!(a.resin_traps.len(), 1);
    let expect = std::f32::consts::PI * 100.0 * 18.0;
    let v = a.resin_traps[0].volume_mm3;
    assert!((v - expect).abs() / expect < 0.08, "{v} vs {expect}");
}

#[test]
fn cup_down_on_plate_is_sealed() {
    let a = run(&tm::cup(), [180.0, 0.0, 0.0], true);
    assert_eq!(a.closed_cavities.len(), 1, "an der Plattform abgedichtet");
}

#[test]
fn cosmetic_mask() {
    let m = tm::cube();
    let c = Cosmetic { cones: vec![NormalCone { dir: [0.0, 0.0, -1.0], angle_deg: 10.0 }], faces: vec![] };
    let a = analyze(&m, [0.0; 3], &AnalysisParams { voxel_mm: Some(0.5), ..Default::default() }, &c);
    assert!((a.overhang.cosmetic_area_mm2 - 400.0).abs() < 1.0);
    let a = analyze(&m, [180.0, 0.0, 0.0], &AnalysisParams { voxel_mm: Some(0.5), ..Default::default() }, &c);
    assert!(a.overhang.cosmetic_area_mm2 < 1e-3, "Sichtfläche zeigt nach oben");
}
