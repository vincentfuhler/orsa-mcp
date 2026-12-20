//! Import der Harz-Voreinstellungen aus einer lokal installierten ELEGOO SatelLite.
//!
//! Es werden nur Werte gelesen (Belichtung, Schichten, Dichte, Typ) und als eigene Harzprofile im
//! ORSA-Konfigurationsordner abgelegt. Es werden keine Elegoo-Dateien kopiert oder ins Repo
//! übernommen; jeder Nutzer importiert aus seiner eigenen Installation.

use crate::Resin;
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const DEFAULT_SATELLITE: &str =
    "/Applications/ELEGOO SatelLite.app/Contents/Resources/resources/resin/material";

/// Harzdaten der installierten SatelLite. macOS: [`DEFAULT_SATELLITE`]. Windows (Electron-Layout,
/// ungeprüft): `<Installation>\resources\resources\resin\material` unter `%ProgramFiles%` bzw.
/// `%LOCALAPPDATA%\Programs`; der erste vorhandene Ordner, sonst der unter `%ProgramFiles%`.
pub fn default_satellite_dir() -> PathBuf {
    #[cfg(windows)]
    {
        let rel = Path::new("ELEGOO SatelLite").join("resources").join("resources").join("resin").join("material");
        let bases = [
            std::env::var_os("ProgramFiles").map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs")),
        ];
        let candidates: Vec<PathBuf> = bases.into_iter().flatten().map(|b| b.join(&rel)).collect();
        if let Some(found) = candidates.iter().find(|p| p.is_dir()) {
            return found.clone();
        }
        if let Some(first) = candidates.into_iter().next() {
            return first;
        }
    }
    PathBuf::from(DEFAULT_SATELLITE)
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ImportReport {
    pub printer: String,
    pub imported: usize,
    pub skipped_existing_user_profiles: usize,
    pub out_dir: String,
    pub note: String,
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k)?.as_f64()
}

fn r3(x: f64) -> f32 {
    ((x * 1000.0).round() / 1000.0) as f32
}

pub fn import(satellite_dir: &Path, printer: &str, out_dir: &Path, version: Option<&str>) -> Result<ImportReport> {
    let placeholder: Resin = toml::from_str(include_str!("../../../profiles/resin-placeholder.toml"))?;
    std::fs::create_dir_all(out_dir)?;
    let mut imported = 0;
    let mut skipped = 0;
    let mut seen = std::collections::HashSet::new();
    let entries = std::fs::read_dir(satellite_dir)
        .with_context(|| format!("SatelLite-Harzdaten nicht gefunden: {}", satellite_dir.display()))?;
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "data")).collect();
    files.sort();
    for path in files {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(doc) = serde_json::from_str::<Value>(&text) else { continue };
        let ap = &doc["platitem"]["vd_printer"]["vd_active_printer"];
        if ap["cloudResinExtraParam"]["cloudResinPrinterName"].as_str() != Some(printer) {
            continue;
        }
        let company = ap["vd_resine_company"].as_str().unwrap_or("ELEGOO");
        let profile = ap["vd_resine_profilename"].as_str().unwrap_or("").trim();
        if profile.is_empty() {
            continue;
        }
        let pp = &ap["vd_printer_printer_para"];
        let rp = &ap["vd_printer_resin_para"];
        let adv = &ap["vd_printer_advanced_para"];
        let layer = r3(num(pp, "vd_printer_printer_para_thickness").unwrap_or(0.05));
        let mut name = format!("{} {}", company_title(company), profile);
        if !seen.insert(name.clone()) {
            name = format!("{name} ({layer} mm)");
        }
        let id = ap["cloudResinExtraParam"]["cloudResinId"].as_str().unwrap_or("?");
        let kind = rp["vd_printer_resin_para_type"].as_str().unwrap_or("");
        let lift = num(pp, "vd_printer_printer_para_lift_dis").unwrap_or(0.0);
        let (lift_note, lift_vals) = if lift <= 0.0 {
            (
                "Hub im Elegoo-Profil 0 (Kippwanne, Drucker steuert die Bewegung) – Hubwerte aus dem ORSA-Platzhalter",
                (
                    placeholder.lift_distance_mm,
                    placeholder.lift_speed_mm_min,
                    placeholder.retract_speed_mm_min,
                    placeholder.bottom_lift_distance_mm,
                    placeholder.bottom_lift_speed_mm_min,
                    placeholder.bottom_retract_speed_mm_min,
                ),
            )
        } else {
            (
                "Hub aus dem Elegoo-Profil (erste Stufe; zweistufige Bewegung nicht abgebildet)",
                (
                    lift as f32,
                    num(pp, "vd_printer_printer_para_lift_speed").unwrap_or(65.0) as f32,
                    num(pp, "vd_printer_printer_para_back_speed").unwrap_or(150.0) as f32,
                    num(pp, "vd_printer_printer_para_bootom_lift_dis").unwrap_or(lift) as f32,
                    num(pp, "vd_printer_printer_para_bottom_lift_speed").unwrap_or(65.0) as f32,
                    num(pp, "vd_printer_printer_para_bottom_back_speed").unwrap_or(150.0) as f32,
                ),
            )
        };
        let resin = Resin {
            name: name.clone(),
            source: format!(
                "Herstellerwerte aus ELEGOO SatelLite{} (Voreinstellung {id}, {printer}{}). {lift_note}. Mit eigenem Belichtungstest prüfen.",
                version.map(|v| format!(" {v}")).unwrap_or_default(),
                if kind.is_empty() { String::new() } else { format!(", Typ {kind}") }
            ),
            calibrated: false,
            density_g_ml: r3(num(rp, "vd_printer_resin_para_density").unwrap_or(1.1)),
            price_per_l: 0.0,
            layer_height_mm: layer,
            bottom_layers: num(pp, "vd_printer_printer_para_bottom_layer").unwrap_or(4.0) as u32,
            transition_layers: num(pp, "vd_printer_printer_para_tanslate_layer_count").unwrap_or(0.0) as u32,
            exposure_s: r3(num(pp, "vd_printer_printer_para_exposure_time").unwrap_or(2.5)),
            bottom_exposure_s: r3(num(pp, "vd_printer_printer_para_bottom_exposure_time").unwrap_or(30.0)),
            exposure_delay_s: r3(num(pp, "vd_printer_printer_para_lightoff_delay").unwrap_or(0.0)),
            pwm_percent: ((num(adv, "vd_printer_advanced_para_led_power").unwrap_or(255.0) / 2.55).round()) as f32,
            lift_distance_mm: lift_vals.0,
            lift_speed_mm_min: lift_vals.1,
            retract_speed_mm_min: lift_vals.2,
            bottom_lift_distance_mm: lift_vals.3,
            bottom_lift_speed_mm_min: lift_vals.4,
            bottom_retract_speed_mm_min: lift_vals.5,
        };
        let stem = format!("elegoo-{}", slug(&name.trim_start_matches("Elegoo ").to_string()));
        let target = out_dir.join(format!("{stem}.toml"));
        // Nur eigene Importe überschreiben; Nutzerprofile mit gleichem Namen bleiben unberührt
        if target.exists() && !std::fs::read_to_string(&target).unwrap_or_default().contains("ELEGOO SatelLite") {
            skipped += 1;
            continue;
        }
        let header = "# Importiert aus ELEGOO SatelLite (lokale Installation). Nicht ins Repo einchecken.\n";
        std::fs::write(&target, format!("{header}{}", toml::to_string_pretty(&resin)?))?;
        imported += 1;
    }
    Ok(ImportReport {
        printer: printer.into(),
        imported,
        skipped_existing_user_profiles: skipped,
        out_dir: out_dir.display().to_string(),
        note: "Herstellerwerte, nicht für dieses Gerät kalibriert. Hub siehe Herkunft im Profil.".into(),
    })
}

fn company_title(c: &str) -> String {
    if c.eq_ignore_ascii_case("elegoo") { "Elegoo".into() } else { c.into() }
}

pub fn slug(name: &str) -> String {
    let s: String = name
        .replace('+', " plus ")
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}
