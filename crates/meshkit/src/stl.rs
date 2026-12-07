use crate::{Mesh, V3};
use anyhow::{Context, Result, bail};
use std::{fs, io::Write, path::Path};

pub fn read(path: impl AsRef<Path>) -> Result<Mesh> {
    let path = path.as_ref();
    let data = fs::read(path).with_context(|| format!("STL lesen: {}", path.display()))?;
    parse(&data)
}

pub fn parse(data: &[u8]) -> Result<Mesh> {
    let is_binary = data.len() >= 84 && {
        let n = u32::from_le_bytes(data[80..84].try_into().unwrap()) as usize;
        84 + n * 50 == data.len()
    };
    let mut m = if is_binary {
        parse_binary(data)?
    } else {
        parse_ascii(std::str::from_utf8(data).context("STL weder binär noch ASCII")?)?
    };
    m.weld();
    if m.faces.is_empty() {
        bail!("STL enthält keine Dreiecke");
    }
    Ok(m)
}

fn parse_binary(data: &[u8]) -> Result<Mesh> {
    let n = u32::from_le_bytes(data[80..84].try_into()?) as usize;
    let mut m = Mesh::default();
    let f = |o: usize| f32::from_le_bytes(data[o..o + 4].try_into().unwrap());
    for i in 0..n {
        let o = 84 + i * 50 + 12;
        let base = m.vertices.len() as u32;
        for k in 0..3 {
            let p = o + k * 12;
            m.vertices.push(V3::new(f(p), f(p + 4), f(p + 8)));
        }
        m.faces.push([base, base + 1, base + 2]);
    }
    Ok(m)
}

fn parse_ascii(s: &str) -> Result<Mesh> {
    let mut m = Mesh::default();
    let mut tri = Vec::with_capacity(3);
    for line in s.lines() {
        let mut it = line.split_whitespace();
        if it.next() == Some("vertex") {
            let c: Vec<f32> = it.map(|x| x.parse()).collect::<Result<_, _>>()?;
            if c.len() != 3 {
                bail!("Ungültige vertex-Zeile: {line}");
            }
            tri.push(V3::new(c[0], c[1], c[2]));
            if tri.len() == 3 {
                let base = m.vertices.len() as u32;
                m.vertices.append(&mut tri);
                m.faces.push([base, base + 1, base + 2]);
            }
        }
    }
    Ok(m)
}

pub fn write_binary(path: impl AsRef<Path>, m: &Mesh) -> Result<()> {
    let mut out = Vec::with_capacity(84 + m.faces.len() * 50);
    let mut header = [0u8; 80];
    let tag = b"mslicer-ai meshkit";
    header[..tag.len()].copy_from_slice(tag);
    out.write_all(&header)?;
    out.write_all(&(m.faces.len() as u32).to_le_bytes())?;
    for i in 0..m.faces.len() {
        let n = m.normal(i);
        for v in std::iter::once(n).chain(m.tri(i)) {
            for k in 0..3 {
                out.write_all(&v[k].to_le_bytes())?;
            }
        }
        out.write_all(&[0, 0])?;
    }
    fs::write(path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives::cuboid;

    #[test]
    fn roundtrip() {
        let m = cuboid(V3::zeros(), V3::repeat(5.0));
        let dir = std::env::temp_dir().join("meshkit_stl_rt.stl");
        write_binary(&dir, &m).unwrap();
        let r = read(&dir).unwrap();
        assert_eq!(r.vertices.len(), 8);
        assert_eq!(r.faces.len(), 12);
        assert!((r.volume() - 125.0).abs() < 1e-3);
    }
}
