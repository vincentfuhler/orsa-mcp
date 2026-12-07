use anyhow::Result;
use std::path::PathBuf;

fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "testdata".into()));
    std::fs::create_dir_all(&dir)?;
    for (name, m) in testmodels::all() {
        let p = dir.join(format!("{name}.stl"));
        meshkit::stl::write_binary(&p, &m)?;
        println!("{} ({} Dreiecke, {:.0} mm³)", p.display(), m.faces.len(), m.volume());
    }
    if std::env::args().any(|a| a == "--big") {
        // Lasttest: fein tesselierte Hohlkugel mit Henkel-Überhang (~0.5 M Dreiecke)
        let c = meshkit::V3::new(0.0, 0.0, 25.0);
        let mut m = meshkit::primitives::sphere(c, 25.0, 720);
        m.append(&meshkit::primitives::sphere(c, 23.0, 360).flipped());
        let p = dir.join("big_hollow_sphere.stl");
        meshkit::stl::write_binary(&p, &m)?;
        println!("{} ({} Dreiecke)", p.display(), m.faces.len());
    }
    Ok(())
}
