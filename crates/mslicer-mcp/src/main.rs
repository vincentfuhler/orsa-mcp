//! Lokaler MCP-Server (stdio) für den mslicer-ai-Workflow.
//! stdout gehört dem Protokoll – Logs nur nach stderr.

mod session;

use analyze::{AnalysisParams, Cosmetic};
use base64::Engine;
use orient::Constraints;
use render::View;
use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use session::{Overlay, Session};
use std::sync::{Arc, Mutex};
use supportgen::{EditOp, SupportParams};

#[derive(Clone)]
struct Server {
    state: Arc<Mutex<Session>>,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LoadMeshArgs {
    /// Absoluter Pfad zu .stl (binär oder ASCII).
    path: String,
    /// Skalierung (z. B. 25.4 für Zoll-Modelle).
    scale: Option<f32>,
    /// Sichtflächen (Modellkoordinaten) – dort möglichst keine Stützennarben.
    cosmetic: Option<Cosmetic>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct AnalyzeArgs {
    /// Euler-Grad [x, y, z]; ohne Angabe: aktuelle Rotation.
    rotation_deg: Option<[f32; 3]>,
    params: Option<AnalysisParams>,
    cosmetic: Option<Cosmetic>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SuggestArgs {
    /// Anzahl Vorschläge (1–20, Standard 5).
    n: Option<usize>,
    constraints: Option<Constraints>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct GenerateArgs {
    rotation_deg: Option<[f32; 3]>,
    params: Option<SupportParams>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EditArgs {
    /// Operationen in Reihenfolge; schlägt eine fehl, bleibt der alte Stand erhalten.
    ops: Vec<EditOp>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RenderArgs {
    /// Ansichten: iso, iso_back, front, back, left, right, top, bottom. Standard: [iso, front].
    views: Option<Vec<View>>,
    /// Overlays (Standard alle an): Überhänge orange, Sichtflächen blau, Stützen grün, Inseln rot.
    overlay: Option<Overlay>,
    /// Kantenlänge in px (128–2048, Standard 768).
    size: Option<u32>,
    /// Optional: PNGs zusätzlich in dieses Verzeichnis schreiben.
    save_dir: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct SliceArgs {
    /// Eingebauter Profilname (elegoo-saturn-4-ultra-16k) oder Pfad zu einer Profil-TOML.
    profile: String,
    /// Ausgabedatei, Endung muss zum Profilformat passen (.goo).
    out: String,
    /// Verschiebung auf der Plattform in mm [x, y] (Standard: Mitte).
    offset_mm: Option<[f32; 2]>,
}

fn err(e: impl std::fmt::Display) -> McpError {
    McpError::invalid_params(e.to_string(), None)
}

/// Fachliche Fehler als Tool-Ergebnis mit `isError: true` (das Modell sieht und korrigiert sie);
/// nur Protokoll-/Interne Fehler als JSON-RPC-Fehler.
fn json<T: serde::Serialize>(r: Result<T, McpError>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(v) => Ok(CallToolResult::success(vec![ContentBlock::json(&v)?])),
        Err(e) if e.code == rmcp::model::ErrorCode::INVALID_PARAMS => {
            Ok(CallToolResult::error(vec![ContentBlock::text(format!("Fehler: {}", e.message))]))
        }
        Err(e) => Err(e),
    }
}

impl Server {
    fn new() -> Self {
        Self { state: Arc::new(Mutex::new(Session::default())), tool_router: Self::tool_router() }
    }

    /// Rechenintensives aus dem async-Kontext heraus.
    async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Session) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T, McpError> {
        let st = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let mut s = st.lock().map_err(|_| anyhow::anyhow!("Sitzung blockiert (Panic in vorherigem Aufruf)"))?;
            f(&mut s)
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(err)
    }
}

#[tool_router]
impl Server {
    #[tool(description = "STL laden (setzt Sitzung zurück). Liefert Maße, Volumen, Wasserdichtheit, Warnungen.")]
    async fn load_mesh(&self, Parameters(a): Parameters<LoadMeshArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.load_mesh(&a.path, a.scale, a.cosmetic)).await)
    }

    #[tool(description = "Druckbarkeitsanalyse für eine Rotation: Inseln, Überhangfläche, Saugnäpfe, Harzfallen, \
geschlossene Hohlräume, Querschnitt/Abzugsfläche je Schicht, Narben auf Sichtflächen. Setzt die aktuelle Rotation.")]
    async fn analyze(&self, Parameters(a): Parameters<AnalyzeArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.analyze(a.rotation_deg, a.params, a.cosmetic)).await)
    }

    #[tool(description = "Orientierungsvorschläge mit Score (kleiner = besser), Einzeltermen, Kennzahlen und Begründung. \
Ändert die aktuelle Rotation nicht – gewählte Rotation danach an analyze übergeben.")]
    async fn suggest_orientations(&self, Parameters(a): Parameters<SuggestArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.suggest(a.n.unwrap_or(5), a.constraints)).await)
    }

    #[tool(description = "Deterministische Punktstützen + Raft für die aktuelle (oder angegebene) Rotation erzeugen \
und per Raster verifizieren. Report listet Stützen (IDs, Kontakt im Analyse-Rahmen) und ungestützte Inseln.")]
    async fn generate_supports(&self, Parameters(a): Parameters<GenerateArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.generate_supports(a.rotation_deg, a.params)).await)
    }

    #[tool(description = "Stützen gezielt ändern: add {x,y,z?}, remove {id}, remove_in_radius {x,y,z?,radius_mm}, \
move {id,x,y,z?}, set_size {ids,tip_diameter_mm?,shaft_diameter_mm?}, support_islands. Koordinaten im Analyse-Rahmen. \
Danach automatische Verifikation.")]
    async fn edit_supports(&self, Parameters(a): Parameters<EditArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.edit_supports(&a.ops)).await)
    }

    #[tool(description = "PNG-Ansichten mit Overlays rendern (Überhänge orange, Sichtflächen blau, Überhang auf Sichtfläche \
magenta, Stützen/Raft grün, Inseln rote Punkte, Plattformgitter 5 mm).")]
    async fn render(&self, Parameters(a): Parameters<RenderArgs>) -> Result<CallToolResult, McpError> {
        let views = a.views.unwrap_or_else(|| vec![View::Iso, View::Front]);
        let overlay = a.overlay.unwrap_or_default();
        let size = a.size.unwrap_or(768);
        let save_dir = a.save_dir.clone();
        let imgs = match self.with(move |s| s.render(&views, &overlay, size)).await {
            Ok(i) => i,
            Err(e) => return json::<()>(Err(e)),
        };
        let mut content = Vec::new();
        let mut saved = Vec::new();
        for (v, png) in &imgs {
            if let Some(dir) = &save_dir {
                std::fs::create_dir_all(dir).map_err(err)?;
                let p = std::path::Path::new(dir).join(format!("{v:?}.png").to_lowercase());
                std::fs::write(&p, png).map_err(err)?;
                saved.push(p.display().to_string());
            }
            content.push(ContentBlock::image(base64::engine::general_purpose::STANDARD.encode(png), "image/png"));
        }
        let names: Vec<String> = imgs.iter().map(|(v, _)| format!("{v:?}").to_lowercase()).collect();
        content.insert(0, ContentBlock::text(format!("Ansichten: {} {}", names.join(", "), if saved.is_empty() { String::new() } else { format!("(gespeichert: {})", saved.join(", ")) })));
        Ok(CallToolResult::success(content))
    }

    #[tool(description = "Modell (+ Stützen/Raft, falls vorhanden) mit mslicer zu .goo slicen, Datei zurücklesen und prüfen. \
Verweigert, solange ungestützte Inseln existieren.")]
    async fn slice(&self, Parameters(a): Parameters<SliceArgs>) -> Result<CallToolResult, McpError> {
        json(self.with(move |s| s.slice(&a.profile, &a.out, a.offset_mm)).await)
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "mslicer-ai",
    version = "0.1.0",
    instructions = "Resin-Slicer-Werkzeuge (mslicer-ai). Ablauf: load_mesh -> suggest_orientations -> analyze(rotation) -> generate_supports -> render (Overlays pruefen) -> edit_supports -> slice. Koordinaten in mm im Analyse-Rahmen: rotiertes Modell, XY zentriert, tiefster Punkt z=0. Rotation = Euler-Grad [x,y,z], R = Rz*Ry*Rx (wie mslicer). Schwellen und Abbruchkriterien: CLAUDE.md im Repo."
)]
impl ServerHandler for Server {}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::args().any(|a| a == "--version") {
        println!("mslicer-mcp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    eprintln!("mslicer-mcp {} – MCP über stdio", env!("CARGO_PKG_VERSION"));
    let service = Server::new().serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
