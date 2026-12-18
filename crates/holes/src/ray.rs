//! Gemeinsame Strahl-Helfer für Vorschläge ([`crate::suggest`]) und gesetzte Löcher
//! ([`crate::probe`]).

use meshkit::{V3, rays::LineHit};

/// Proben auf dem Ring um ein Loch (Mindestwandabstand).
pub(crate) const RING_SAMPLES: usize = 8;

/// Feste Abschnitte `(Eintritt, Austritt, Austrittsdreieck)` entlang einer Geraden
/// (t aufsteigend; `None`, wenn die Schnitte nicht sauber wechseln, z. B. bei Treffern genau auf
/// Kanten).
pub(crate) fn solid_intervals(hits: &[LineHit]) -> Option<Vec<(f32, f32, u32)>> {
    let mut out = Vec::new();
    let mut start: Option<f32> = None;
    for h in hits {
        match (h.entering, start) {
            (true, None) => start = Some(h.t),
            (false, Some(a)) => {
                out.push((a, h.t, h.face));
                start = None;
            }
            _ => return None,
        }
    }
    start.is_none().then_some(out)
}

/// Zwei Einheitsvektoren senkrecht zu `d` (und zueinander) für den Ring um eine Bohrachse.
pub(crate) fn ring_basis(d: V3) -> (V3, V3) {
    let helper = if d.z.abs() < 0.9 { V3::z() } else { V3::x() };
    let u = helper.cross(&d).normalize();
    (u, d.cross(&u))
}

/// Versatz der `k`-ten Ringprobe (Radius `radius`) in der Ebene von `(u, v)`.
pub(crate) fn ring_offset((u, v): (V3, V3), radius: f32, k: usize) -> V3 {
    let a = k as f32 * std::f32::consts::TAU / RING_SAMPLES as f32;
    (u * a.cos() + v * a.sin()) * radius
}

/// Dreieck `face` als Sichtfläche markiert?
pub(crate) fn flagged(mask: &[bool], face: u32) -> bool {
    mask.get(face as usize).copied().unwrap_or(false)
}
