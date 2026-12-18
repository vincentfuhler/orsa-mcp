//! `save_resin`: Harzwerte aus dem Chat als eigenes Profil in ORSA speichern.
//!
//! Fehlende Werte kommen aus einem Basisprofil (`based_on`, id aus `mslicer_resins`, auch
//! `elegoo-official/…`). Vor dem Senden prüft der Server plausible Bereiche; ORSA prüft selbst
//! noch einmal und schreibt `resins/<id>.toml`.
//!
//! ```json
//! {"cmd":"save_resin","resin":{…},"id":"optionale-kennung","overwrite":false}
//! → ok {"ok":true,"id":"<kennung>","created":true,"path":"…"}
//! ```

use anyhow::{Result, bail, ensure};
use meshkit::Lang;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Werte eines Harzprofils (alle Felder außer `name`/`source`); `optional` = mit Standardwert
/// (`calibrated` false, `price_per_l` 0), alle anderen müssen angegeben oder geerbt sein.
const VALUE_FIELDS: [(&str, bool); 16] = [
    ("calibrated", true),
    ("density_g_ml", false),
    ("price_per_l", true),
    ("layer_height_mm", false),
    ("bottom_layers", false),
    ("transition_layers", false),
    ("exposure_s", false),
    ("bottom_exposure_s", false),
    ("exposure_delay_s", false),
    ("pwm_percent", false),
    ("lift_distance_mm", false),
    ("lift_speed_mm_min", false),
    ("retract_speed_mm_min", false),
    ("bottom_lift_distance_mm", false),
    ("bottom_lift_speed_mm_min", false),
    ("bottom_retract_speed_mm_min", false),
];

/// Felder, die nie aus dem Basisprofil kommen: Name und Herkunft beschreiben das neue Profil,
/// „kalibriert“ gilt nur für die Werte, die wirklich getestet wurden.
const NOT_INHERITED: [&str; 3] = ["name", "source", "calibrated"];

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveResinArgs {
    /// Anzeigename des Profils, z. B. „Elegoo ABS-Like Grau (eigene Werte)“.
    pub name: String,
    /// Herkunft der Werte (Pflicht): „Vom Nutzer im Chat angegeben“, eine URL oder
    /// „Belichtungstest vom 2026-12-18“.
    pub source: String,
    /// Basisprofil (`id` aus `mslicer_resins`, auch `elegoo-official/…`): nicht angegebene
    /// Werte kommen daher. Ohne Basis müssen alle Pflichtwerte angegeben sein.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub based_on: Option<String>,
    /// Kennung (Dateiname ohne .toml); Standard: aus dem Namen gebildet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Vorhandenes Profil gleicher Kennung ersetzen. NUR nach ausdrücklicher Zustimmung des
    /// Nutzers (Standard false).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
    /// Werte durch eigenen Belichtungstest bestätigt (Standard false; wird nie geerbt).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibrated: Option<bool>,
    /// Dichte in g/ml (typisch 1,05–1,25).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub density_g_ml: Option<f32>,
    /// Preis je Liter (Standard 0).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_per_l: Option<f32>,
    /// Schichthöhe in mm (0,01–0,3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_height_mm: Option<f32>,
    /// Anzahl Bodenschichten.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_layers: Option<u32>,
    /// Übergangsschichten zwischen Boden- und Normalbelichtung.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition_layers: Option<u32>,
    /// Belichtung je Schicht in s (0,1–60).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposure_s: Option<f32>,
    /// Belichtung der Bodenschichten in s (1–300).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_exposure_s: Option<f32>,
    /// Wartezeit vor dem Belichten in s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposure_delay_s: Option<f32>,
    /// Lichtleistung in % (1–100).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pwm_percent: Option<f32>,
    /// Hubhöhe in mm.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lift_distance_mm: Option<f32>,
    /// Hubgeschwindigkeit in mm/min.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lift_speed_mm_min: Option<f32>,
    /// Rückzugsgeschwindigkeit in mm/min.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retract_speed_mm_min: Option<f32>,
    /// Hubhöhe der Bodenschichten in mm.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_lift_distance_mm: Option<f32>,
    /// Hubgeschwindigkeit der Bodenschichten in mm/min.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_lift_speed_mm_min: Option<f32>,
    /// Rückzugsgeschwindigkeit der Bodenschichten in mm/min.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_retract_speed_mm_min: Option<f32>,
}

impl SaveResinArgs {
    /// Basis-id, falls angegeben (getrimmt, nicht leer).
    pub fn base_id(&self) -> Option<&str> {
        self.based_on.as_deref().map(str::trim).filter(|b| !b.is_empty())
    }
}

/// Eintrag des Basisprofils in der Antwort von `list_resins`: nach id, sonst nach Name (ohne
/// Groß-/Kleinschreibung).
pub fn base_entry<'a>(list: &'a Value, based_on: &str) -> Result<&'a Value> {
    let resins = list["resins"].as_array().map(Vec::as_slice).unwrap_or_default();
    let entry = resins
        .iter()
        .find(|r| r["id"].as_str() == Some(based_on))
        .or_else(|| resins.iter().find(|r| r["name"].as_str().is_some_and(|n| n.trim().eq_ignore_ascii_case(based_on))));
    match entry {
        Some(e) => Ok(e),
        None => {
            let ids: Vec<&str> = resins.iter().filter_map(|r| r["id"].as_str()).collect();
            bail!("Basisprofil „{based_on}“ nicht gefunden (vorhanden: {})", ids.join(", "))
        }
    }
}

/// Werte des Basisprofils: das TOML des Profils (`file`, falls lesbar), darüber die Felder aus
/// dem `list_resins`-Eintrag (ORSA hat das letzte Wort). Nur Wertefelder.
pub fn base_values(entry: &Value, file: Option<Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for v in [file, Some(entry.clone())].into_iter().flatten() {
        if let Value::Object(m) = v {
            out.extend(m.into_iter().filter(|(k, _)| VALUE_FIELDS.iter().any(|(f, _)| f == k)));
        }
    }
    out
}

/// Basis (ohne `name`, `source`, `calibrated`), darüber die angegebenen Werte → vollständiges
/// Profil. Fehlende Pflichtwerte: Fehler mit der Liste.
pub fn merge(args: &SaveResinArgs, base: Option<&Map<String, Value>>) -> Result<profile::Resin> {
    let name = args.name.trim();
    let source = args.source.trim();
    ensure!(!name.is_empty(), "name fehlt");
    ensure!(!source.is_empty(), "source fehlt (Herkunft der Werte, z. B. „Vom Nutzer im Chat angegeben“ oder eine URL)");
    let mut m: Map<String, Value> = base
        .into_iter()
        .flatten()
        .filter(|(k, _)| !NOT_INHERITED.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Value::Object(given) = serde_json::to_value(args)? else { bail!("Parameter unlesbar") };
    for (k, v) in given {
        if VALUE_FIELDS.iter().any(|(f, _)| *f == k) {
            m.insert(k, v);
        }
    }
    m.insert("name".into(), json!(name));
    m.insert("source".into(), json!(source));
    let missing: Vec<&str> =
        VALUE_FIELDS.iter().filter(|(f, optional)| !optional && m.get(*f).is_none_or(Value::is_null)).map(|(f, _)| *f).collect();
    if !missing.is_empty() {
        match args.base_id() {
            Some(b) => bail!("Basisprofil „{b}“ liefert nicht alle Werte – bitte angeben: {}", missing.join(", ")),
            None => bail!(
                "Werte fehlen: {} – angeben oder based_on (id aus mslicer_resins) für die übrigen Werte nennen",
                missing.join(", ")
            ),
        }
    }
    serde_json::from_value(Value::Object(m)).map_err(|e| anyhow::anyhow!("Harzwerte ungültig: {e}"))
}

/// Plausible Bereiche (ORSA prüft zusätzlich).
pub fn validate(r: &profile::Resin) -> Result<()> {
    let mut bad = Vec::new();
    let mut range = |field: &str, v: f32, lo: f32, hi: f32| {
        if !(v.is_finite() && (lo..=hi).contains(&v)) {
            bad.push(format!("{field} = {v} (erlaubt {lo}–{hi})"));
        }
    };
    range("exposure_s", r.exposure_s, 0.1, 60.0);
    range("bottom_exposure_s", r.bottom_exposure_s, 1.0, 300.0);
    range("layer_height_mm", r.layer_height_mm, 0.01, 0.3);
    range("pwm_percent", r.pwm_percent, 1.0, 100.0);
    range("density_g_ml", r.density_g_ml, 0.5, 3.0);
    for (field, v) in [
        ("price_per_l", r.price_per_l),
        ("exposure_delay_s", r.exposure_delay_s),
        ("lift_distance_mm", r.lift_distance_mm),
        ("lift_speed_mm_min", r.lift_speed_mm_min),
        ("retract_speed_mm_min", r.retract_speed_mm_min),
        ("bottom_lift_distance_mm", r.bottom_lift_distance_mm),
        ("bottom_lift_speed_mm_min", r.bottom_lift_speed_mm_min),
        ("bottom_retract_speed_mm_min", r.bottom_retract_speed_mm_min),
    ] {
        if !(v.is_finite() && v >= 0.0) {
            bad.push(format!("{field} = {v} (muss ≥ 0 sein)"));
        }
    }
    ensure!(bad.is_empty(), "Werte unplausibel: {}", bad.join("; "));
    Ok(())
}

/// Befehl an ORSA.
pub fn command(args: &SaveResinArgs, resin: &profile::Resin) -> Value {
    let mut cmd = json!({"cmd": "save_resin", "resin": resin, "overwrite": args.overwrite.unwrap_or(false)});
    if let Some(id) = args.id.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
        cmd["id"] = json!(id);
    }
    cmd
}

/// Kennung als relativer Pfad unter `resins/` (keine absoluten Pfade, kein `..`).
pub fn safe_rel_path(id: &str) -> Option<std::path::PathBuf> {
    std::path::Path::new(id)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        .then(|| format!("{id}.toml").into())
}

/// Statuszeile nach dem Speichern (Oberflächensprache).
pub fn status(name: &str, reply: &Value, lang: Lang) -> String {
    let id = reply["id"].as_str().unwrap_or("?");
    let created = reply["created"].as_bool().unwrap_or(true);
    match (lang, created) {
        (Lang::De, true) => format!("Harzprofil „{name}“ angelegt (id {id}) – nicht ausgewählt"),
        (Lang::De, false) => format!("Harzprofil „{name}“ überschrieben (id {id}) – nicht ausgewählt"),
        (Lang::En, true) => format!("Resin profile “{name}” created (id {id}) – not selected"),
        (Lang::En, false) => format!("Resin profile “{name}” overwritten (id {id}) – not selected"),
    }
}

/// Zusatz zu einem Fehler von ORSA ohne `overwrite`, wenn das Profil schon existiert.
pub fn exists_hint(msg: &str) -> Option<&'static str> {
    let m = msg.to_lowercase();
    ["exist", "vorhanden", "bereits", "already"].iter().any(|w| m.contains(w)).then_some(
        "Nutzer fragen, ob das vorhandene Profil überschrieben werden soll (dann overwrite:true), oder anderen Namen bzw. id wählen",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> SaveResinArgs {
        serde_json::from_value(v).unwrap()
    }

    fn placeholder() -> Value {
        serde_json::to_value(toml_resin()).unwrap()
    }

    fn toml_resin() -> profile::Resin {
        serde_json::from_value(json!({
            "name": "Elegoo Standard Grau", "source": "https://www.elegoo.com/…", "calibrated": true,
            "density_g_ml": 1.1, "price_per_l": 30.0, "layer_height_mm": 0.05, "bottom_layers": 4,
            "transition_layers": 6, "exposure_s": 2.5, "bottom_exposure_s": 30.0, "exposure_delay_s": 1.0,
            "pwm_percent": 100.0, "lift_distance_mm": 5.0, "lift_speed_mm_min": 65.0, "retract_speed_mm_min": 150.0,
            "bottom_lift_distance_mm": 5.0, "bottom_lift_speed_mm_min": 65.0, "bottom_retract_speed_mm_min": 150.0,
        }))
        .unwrap()
    }

    /// Mit Basis: angegebene Werte gewinnen, der Rest kommt aus der Basis; Name, Herkunft und
    /// „kalibriert“ nie aus der Basis.
    #[test]
    fn merge_with_base() {
        let list = json!({"resins": [{"id": "elegoo-official/standard-grau", "name": "Elegoo Standard Grau", "exposure_s": 2.5}]});
        let entry = base_entry(&list, "elegoo-official/standard-grau").unwrap();
        let base = base_values(entry, Some(placeholder()));
        let a = args(json!({"name": " Grau eigen ", "source": "Vom Nutzer im Chat angegeben",
                            "based_on": "elegoo-official/standard-grau", "exposure_s": 2.1, "bottom_layers": 5}));
        let r = merge(&a, Some(&base)).unwrap();
        assert_eq!(r.name, "Grau eigen");
        assert_eq!(r.source, "Vom Nutzer im Chat angegeben");
        assert!(!r.calibrated, "kalibriert wird nicht geerbt");
        assert_eq!((r.exposure_s, r.bottom_layers), (2.1, 5));
        assert_eq!((r.bottom_exposure_s, r.layer_height_mm, r.price_per_l), (30.0, 0.05, 30.0));
        validate(&r).unwrap();

        // Basis per Name; Eintrag aus list_resins gewinnt über die Datei
        let entry = base_entry(&list, "elegoo standard grau").unwrap();
        assert_eq!(entry["id"], "elegoo-official/standard-grau");
        let base = base_values(entry, Some(json!({"exposure_s": 9.0, "pwm_percent": 80.0})));
        assert_eq!((base["exposure_s"].as_f64(), base["pwm_percent"].as_f64()), (Some(2.5), Some(80.0)));
        assert!(base.get("name").is_none() && base.get("id").is_none());

        let e = base_entry(&list, "gibt-es-nicht").unwrap_err().to_string();
        assert!(e.contains("elegoo-official/standard-grau"), "{e}");
    }

    /// Ohne Basis: fehlende Pflichtwerte als Liste; `calibrated` und `price_per_l` optional.
    #[test]
    fn merge_without_base_lists_missing() {
        let e = merge(&args(json!({"name": "X", "source": "Chat", "exposure_s": 2.0})), None).unwrap_err().to_string();
        assert!(e.contains("density_g_ml") && e.contains("bottom_retract_speed_mm_min") && e.contains("based_on"), "{e}");
        assert!(!e.contains(" exposure_s") && !e.contains("price_per_l") && !e.contains("calibrated"), "{e}");

        let mut full = placeholder();
        full.as_object_mut().unwrap().remove("price_per_l");
        full.as_object_mut().unwrap().remove("calibrated");
        full["name"] = json!("Voll");
        let r = merge(&args(full), None).unwrap();
        assert_eq!((r.price_per_l, r.calibrated), (0.0, false));

        // Basis ohne alle Werte (nur Teilfelder aus list_resins): Hinweis auf die Basis
        let list = json!({"resins": [{"id": "b", "name": "B", "exposure_s": 2.5, "layer_height_mm": 0.05}]});
        let base = base_values(base_entry(&list, "b").unwrap(), None);
        let e = merge(&args(json!({"name": "X", "source": "Chat", "based_on": "b"})), Some(&base)).unwrap_err().to_string();
        assert!(e.contains("Basisprofil „b“") && e.contains("bottom_exposure_s") && !e.contains("layer_height_mm"), "{e}");

        assert!(merge(&args(json!({"name": " ", "source": "Chat"})), None).is_err());
        assert!(merge(&args(json!({"name": "X", "source": ""})), None).unwrap_err().to_string().contains("source"));
        // Tippfehler im Feldnamen fällt auf statt still ignoriert zu werden
        assert!(serde_json::from_value::<SaveResinArgs>(json!({"name": "X", "source": "Y", "exposure": 2.0})).is_err());
    }

    #[test]
    fn validate_ranges() {
        let ok = toml_resin();
        validate(&ok).unwrap();
        for (field, v, want) in [
            ("exposure_s", 0.05, "exposure_s"),
            ("exposure_s", 61.0, "exposure_s"),
            ("bottom_exposure_s", 0.5, "bottom_exposure_s"),
            ("bottom_exposure_s", 301.0, "bottom_exposure_s"),
            ("layer_height_mm", 0.005, "layer_height_mm"),
            ("layer_height_mm", 0.35, "layer_height_mm"),
            ("lift_speed_mm_min", -1.0, "lift_speed_mm_min"),
            ("pwm_percent", 120.0, "pwm_percent"),
        ] {
            let mut v2 = serde_json::to_value(&ok).unwrap();
            v2[field] = json!(v);
            let r: profile::Resin = serde_json::from_value(v2).unwrap();
            let e = validate(&r).unwrap_err().to_string();
            assert!(e.contains(want), "{field}={v}: {e}");
        }
        // Grenzen selbst sind erlaubt
        let mut v2 = serde_json::to_value(&ok).unwrap();
        v2["exposure_s"] = json!(0.1);
        v2["bottom_exposure_s"] = json!(300.0);
        v2["layer_height_mm"] = json!(0.3);
        validate(&serde_json::from_value(v2).unwrap()).unwrap();
    }

    #[test]
    fn command_status_and_paths() {
        let r = toml_resin();
        let cmd = command(&args(json!({"name": "X", "source": "Y", "id": " mein-grau "})), &r);
        assert_eq!((cmd["cmd"].as_str(), cmd["id"].as_str(), cmd["overwrite"].as_bool()), (Some("save_resin"), Some("mein-grau"), Some(false)));
        assert_eq!(cmd["resin"]["bottom_retract_speed_mm_min"], 150.0);
        assert!(command(&args(json!({"name": "X", "source": "Y", "overwrite": true})), &r).get("id").is_none());

        let reply = json!({"ok": true, "id": "grau", "created": false, "path": "/x/grau.toml"});
        assert!(status("Grau", &reply, Lang::De).contains("überschrieben"));
        let en = status("Grau", &json!({"id": "grau", "created": true}), Lang::En);
        assert!(en.contains("created") && meshkit::lang::german_traces(&en).is_empty(), "{en}");

        assert_eq!(safe_rel_path("elegoo-official/grau"), Some("elegoo-official/grau.toml".into()));
        assert!(safe_rel_path("../x").is_none() && safe_rel_path("/etc/x").is_none());
        assert!(exists_hint("ORSA: Harzprofil „grau“ existiert bereits").is_some());
        assert!(exists_hint("ORSA: exposure_s zu groß").is_none());
    }
}
