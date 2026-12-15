//! Ergebnis-Karten für die rechte Karte in ORSA (Befehl `card` im Live-Kanal).
//!
//! Eine Karte gehört zu einem Reiter des Menübands (`model`, `orient`, `supports`) und
//! ersetzt dort die lokalen Werte der App, solange die Sitzung zum angezeigten Modell passt.
//! Zeilen sind `[Bezeichnung, Wert]` oder `[Bezeichnung, Wert, "warn" | "ok"]`.

use serde_json::{Value, json};

use crate::session::Session;

/// Zahl mit Komma als Dezimaltrenner.
fn de(x: f32, decimals: usize) -> String {
    format!("{x:.decimals$}").replace('.', ",")
}

/// Drehung „138,5° / −33,0° / −76,0°“ wie in ORSA (eine Nachkommastelle, Komma, echtes
/// Minuszeichen, keine „−0,0°“).
pub(crate) fn rot(r: [f32; 3]) -> String {
    r.map(|x| format!("{}°", de((x * 10.0).round() / 10.0 + 0.0, 1)).replace('-', "−")).join(" / ")
}

fn row(a: &str, b: impl Into<String>) -> Value {
    json!([a, b.into()])
}

fn row_tone(a: &str, b: impl Into<String>, warn: bool) -> Value {
    json!([a, b.into(), if warn { "warn" } else { "ok" }])
}

fn block(head: impl Into<String>, tag: &str, rows: Vec<Value>) -> Value {
    json!({"head": head.into(), "tag": tag, "rows": rows})
}

fn letter(n: usize) -> char {
    (b'A' + n.min(25) as u8) as char
}

fn card(tab: &str, title: &str, blocks: Vec<Value>) -> Value {
    json!({"tab": tab, "title": title, "blocks": blocks})
}

/// Reiter Modell: „Netz“ (Topologie und Einheit).
pub fn model(s: &Session) -> Option<Value> {
    let i = s.mesh_info.as_ref()?;
    let t = &i.topology;
    let longest = i.size_mm.iter().cloned().fold(0.0, f32::max);
    let mut blocks = vec![
        block(
            "Topologie",
            if t.watertight { "geschlossen" } else { "offen" },
            vec![
                row_tone("Offene Kanten", t.boundary_edges.to_string(), t.boundary_edges > 0),
                row_tone("Nicht-mannigfaltige Kanten", t.non_manifold_edges.to_string(), t.non_manifold_edges > 0),
                row_tone("Gekippte Normalen", t.inconsistent_edges.to_string(), t.inconsistent_edges > 0),
            ],
        ),
        block(
            "Einheit",
            "",
            vec![row("Angenommen", "Millimeter"), row("Größte Kante", format!("{} mm", de(longest, 1)))],
        ),
    ];
    if !i.warnings.is_empty() {
        blocks.push(block("Warnungen", "", i.warnings.iter().map(|w| row_tone(w, "", true)).collect()));
    }
    Some(card("model", "Netz", blocks))
}

/// Reiter Ausrichten: aktuelle Lage (Analyse) und Lagevorschläge.
pub fn orient(s: &Session) -> Option<Value> {
    let mut blocks = Vec::new();
    let mut active = None;
    if let Some(a) = &s.analysis {
        active = Some(a.rotation_deg);
        let mut b = block(
            format!("Lage A · {}", rot(a.rotation_deg)),
            if s.preview { "Vorschau" } else { "aktiv" },
            vec![
                row("Höhe", format!("{} mm", de(a.size_mm[2], 1))),
                row("Stützfläche", format!("{} mm²", de(a.overhang.area_mm2, 0))),
                row_tone("Inseln", a.islands.count.to_string(), a.islands.count > 0),
                row_tone(
                    "Saugnäpfe",
                    if a.suction_cups.is_empty() { "keine".into() } else { a.suction_cups.len().to_string() },
                    !a.suction_cups.is_empty(),
                ),
                row_tone(
                    "Harzfallen",
                    if a.resin_traps.is_empty() { "keine".into() } else { a.resin_traps.len().to_string() },
                    !a.resin_traps.is_empty(),
                ),
                row_tone(
                    "Geschlossene Hohlräume",
                    if a.closed_cavities.is_empty() { "keine".into() } else { a.closed_cavities.len().to_string() },
                    !a.closed_cavities.is_empty(),
                ),
                row_tone(
                    "Max. Abzugsfläche",
                    format!("{} mm²", de(a.cross_section.max_peel_area_mm2, 0)),
                    a.cross_section.max_peel_area_mm2 >= 1500.0,
                ),
            ],
        );
        b["active"] = json!(true);
        blocks.push(b);
    }
    for o in s.suggestions.iter().flatten().take(3) {
        let same = active.is_some_and(|r| r.iter().zip(o.rotation_deg).all(|(a, b)| (a - b).abs() < 0.05));
        if same {
            continue; // steht bereits als aktuelle Lage oben
        }
        let m = &o.metrics;
        blocks.push(block(
            format!("Lage {} · {}", letter(blocks.len()), rot(o.rotation_deg)),
            &format!("Rang {}", o.rank),
            vec![
                row("Höhe", format!("{} mm", de(m.height_mm, 0))),
                row("Stützfläche", format!("{} mm²", de(m.overhang_mm2, 0))),
                row("Inseln", m.islands.to_string()),
                row("Saugnäpfe", if m.suction_mm2 > 0.0 { format!("{} mm²", de(m.suction_mm2, 0)) } else { "keine".into() }),
                row("Max. Abzugsfläche", format!("{} mm²", de(m.max_peel_area_mm2, 0))),
            ],
        ));
    }
    (!blocks.is_empty()).then(|| card("orient", "Lagevorschläge", blocks))
}

/// Reiter Stützen: „Halt“ – Risiken (Tag + Top-3 in Alltagssprache), Prüfergebnis (≤ 5 Zeilen),
/// Details, Kräfte. Der Tag verspricht keinen Druckerfolg („Keine Risiken erkannt · unkalibriert“).
pub fn supports(s: &Session) -> Option<Value> {
    let r = s.support_report.as_ref()?;
    let open = r.unsupported_islands.len();
    let mut blocks = Vec::new();
    if let Some(m) = &s.risks {
        // Texte zentral aus der Engine (dieselben wie in der Halt-Karte von ORSA)
        let shown = m.top(3).len();
        let rows: Vec<Value> = (m.summary_de(3).into_iter().enumerate())
            .map(|(i, [a, b])| if i < shown { row_tone(&a, b, true) } else { row(&a, b) })
            .collect();
        blocks.push(block("Risiken", &m.tag(), rows));
    }
    let n = supportgen::risk::thousands_de;
    let mut check = vec![row("Stützen", format!("{} ({} auf dem Modell)", n(r.count), n(r.on_model)))];
    if let (Some(q), Some(m)) = (r.min_hold_pct, &s.risks) {
        check.push(row_tone("Halt-Quote (min.)", format!("{} % (Ziel {} %)", de(q, 2), de(m.q_min_pct, 1)), q < m.q_min_pct));
    }
    check.extend([
        row_tone("Inseln ohne Halt", n(open), open > 0),
        row_tone("Kontakte auf Sichtflächen", n(r.contacts_on_cosmetic), r.contacts_on_cosmetic > 0),
        row_tone("Längste Stütze", format!("{} mm", de(r.max_support_length_mm, 0)), r.max_support_length_mm >= 40.0),
    ]);
    blocks.push(block("Ergebnis der Prüfung", if open == 0 { "" } else { "offen" }, check));
    let mut details = vec![row("Gesamthöhe", format!("{} mm", de(r.total_height_mm, 1)))];
    if let Some([x, y]) = r.raft_size_mm {
        details.push(row("Raft", format!("{} × {} mm", de(x, 0), de(y, 0))));
    }
    blocks.push(block("Details", "", details));
    if let Some(a) = &s.analysis {
        let suction: f32 = a.suction_cups.iter().map(|p| p.max_area_mm2).fold(0.0, f32::max);
        blocks.push(block(
            "Kräfte",
            "",
            vec![
                row_tone(
                    "Saugnäpfe",
                    if a.suction_cups.is_empty() { "keine".into() } else { format!("{} mm²", de(suction, 0)) },
                    suction >= 10.0,
                ),
                row_tone(
                    "Max. Abzugsfläche",
                    format!("{} mm²", de(a.cross_section.max_peel_area_mm2, 0)),
                    a.cross_section.max_peel_area_mm2 >= 1500.0,
                ),
            ],
        ));
    }
    if !r.warnings.is_empty() {
        blocks.push(block("Hinweise", "", r.warnings.iter().map(|w| row_tone(w, "", true)).collect()));
    }
    Some(card("supports", "Halt", blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_numbers() {
        assert_eq!(de(26.61, 1), "26,6");
        assert_eq!(rot([138.45, -33.0, -75.98]), "138,5° / −33,0° / −76,0°");
        assert_eq!(rot([43.46, 13.71, -0.04]), "43,5° / 13,7° / 0,0°");
    }

    /// Halt-Karte: Tag ohne Freigabe-Versprechen, Top-3 in Alltagssprache.
    #[test]
    fn supports_card_shows_tag_and_top3() {
        let mut s = Session::default();
        let m = testmodels::island_hook();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let risks = supportgen::risks(&m, &set, &rep, &Default::default());
        s.mesh = Some(m);
        (s.supports, s.support_report, s.risks) = (Some(set), Some(rep), Some(risks.clone()));
        let c = supports(&s).unwrap();
        let b = &c["blocks"][0];
        assert_eq!(b["head"], "Risiken");
        assert_eq!(b["tag"], "Prüfen · unkalibriert");
        let rows = b["rows"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= 4);
        assert_eq!(rows[0][0], risks.zones[0].text.as_str());
        assert!(rows[0][0].as_str().unwrap().contains("lange, dünne Stützen"), "{rows:?}");
        assert_eq!(rows[0][2], "warn");
        assert!(c["blocks"].as_array().unwrap().iter().all(|b| b["tag"] != "bestanden"));
        assert!(c["blocks"][1]["rows"].as_array().unwrap().len() <= 5);

        // ohne Risiken: „Keine Risiken erkannt · unkalibriert“, keine Zeilen
        let m = testmodels::cube();
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        s.risks = Some(supportgen::risks(&m, &set, &rep, &Default::default()));
        (s.supports, s.support_report) = (Some(set), Some(rep));
        let c = supports(&s).unwrap();
        assert_eq!(c["blocks"][0]["tag"], "Keine Risiken erkannt · unkalibriert");
        assert!(c["blocks"][0]["rows"].as_array().unwrap().is_empty());
    }

    /// Große flache Unterseite: Hinweis der Engine als erste Risiko-Zeile (gleicher Text wie in
    /// ORSA), Stützenzahl mit Tausenderpunkt.
    #[test]
    fn supports_card_shows_flat_underside() {
        let mut s = Session::default();
        let m = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::new(40.0, 30.0, 3.0));
        let (set, rep) = supportgen::generate(&m, [0.0; 3], &Default::default(), &Default::default());
        let risks = supportgen::risks(&m, &set, &rep, &Default::default());
        let count = set.supports.len();
        s.mesh = Some(m);
        (s.supports, s.support_report, s.risks) = (Some(set), Some(rep), Some(risks.clone()));
        let c = supports(&s).unwrap();
        let rows = c["blocks"][0]["rows"].as_array().unwrap();
        assert_eq!(rows[0][0], supportgen::risk::FLAT_UNDERSIDE_DE);
        assert_eq!(rows[0][1], risks.flat_underside().unwrap().value_text.as_str());
        let stuetzen = c["blocks"][1]["rows"][0][1].as_str().unwrap();
        assert!(count >= 1000 || !stuetzen.contains('.'));
        assert!(stuetzen.starts_with(&supportgen::risk::thousands_de(count)), "{stuetzen}");
    }

    #[test]
    fn empty_session_has_no_cards() {
        let s = Session::default();
        assert!(model(&s).is_none() && orient(&s).is_none() && supports(&s).is_none());
    }
}
