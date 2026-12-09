//! Live-Ansicht: schiebt nach jedem Schritt Szene + Statuszeile an die mslicer-GUI
//! (Fork-Branch `mslicer-ai-live`, Start mit `--live`). Protokoll siehe mslicer `system/live.rs`.
//!
//! Umgebungsvariablen:
//! - `MSLICER_LIVE=1`      Live-Ansicht automatisch beim ersten Schritt öffnen (GUI ggf. starten)
//! - `MSLICER_LIVE_PORT`   Port (Standard 47830)
//! - `MSLICER_GUI`         Pfad zur mslicer-GUI (Standard: ../upstream/target/release/mslicer neben diesem Repo)
//!
//! Fehler der Live-Ansicht brechen nie ein Tool ab – sie landen in `last_error`.

use anyhow::{Context, Result, anyhow, bail};
use meshkit::Mesh;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub const DEFAULT_PORT: u16 = 47830;

pub struct SceneObject {
    pub name: String,
    pub mesh: Mesh,
    pub color: [f32; 3],
    /// `"model"` | `"supports"` (optional, für die Anzeige in der GUI)
    pub role: Option<&'static str>,
}

/// Szene für die Live-Ansicht: Objekte plus optionale Angaben aus der Session
/// (Drehung bereits in die Meshes eingerechnet, nur zur Anzeige).
#[derive(Default)]
pub struct LiveScene {
    pub objects: Vec<SceneObject>,
    pub rotation_deg: Option<[f32; 3]>,
    pub supports: Option<usize>,
}

pub struct LiveLink {
    enabled: bool,
    port: u16,
    gui: Option<PathBuf>,
    conn: Option<(TcpStream, BufReader<TcpStream>)>,
    dir: PathBuf,
    seq: u64,
    last_files: Vec<PathBuf>,
    child: Option<Child>,
    last_error: Option<String>,
    platform: Option<([u32; 2], [f32; 3])>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LiveStatus {
    pub enabled: bool,
    pub connected: bool,
    pub port: u16,
    pub gui: Option<String>,
    pub gui_started_by_server: bool,
    pub last_error: Option<String>,
}

impl LiveLink {
    pub fn new(enabled: bool, port: u16, gui: Option<PathBuf>) -> Self {
        let dir = std::env::temp_dir().join(format!("mslicer-ai-live-{}", std::process::id()));
        Self {
            enabled,
            port,
            gui,
            conn: None,
            dir,
            seq: 0,
            last_files: Vec::new(),
            child: None,
            last_error: None,
            platform: None,
        }
    }

    pub fn from_env() -> Self {
        let enabled = std::env::var("MSLICER_LIVE").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let port = std::env::var("MSLICER_LIVE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
        let gui = std::env::var_os("MSLICER_GUI").map(PathBuf::from).or_else(default_gui).filter(|p| p.exists());
        Self::new(enabled, port, gui)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set_platform(&mut self, resolution_px: [u32; 2], size_mm: [f32; 3]) {
        self.platform = Some((resolution_px, size_mm));
    }

    pub fn status(&self) -> LiveStatus {
        LiveStatus {
            enabled: self.enabled,
            connected: self.conn.is_some(),
            port: self.port,
            gui: self.gui.as_ref().map(|p| p.display().to_string()),
            gui_started_by_server: self.child.is_some(),
            last_error: self.last_error.clone(),
        }
    }

    /// Aktivieren und verbinden (startet die GUI, falls nötig und möglich).
    pub fn open(&mut self) -> Result<()> {
        self.enabled = true;
        self.ensure()
    }

    pub fn close(&mut self) {
        self.enabled = false;
        self.conn = None;
    }

    fn try_connect(&mut self) -> bool {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        match TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            Ok(s) => {
                let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = s.set_nodelay(true);
                match s.try_clone() {
                    Ok(r) => {
                        self.conn = Some((s, BufReader::new(r)));
                        true
                    }
                    Err(_) => false,
                }
            }
            Err(_) => false,
        }
    }

    fn ensure(&mut self) -> Result<()> {
        if !self.enabled {
            bail!("Live-Ansicht ist aus");
        }
        if self.conn.is_some() || self.try_connect() {
            return Ok(());
        }
        let gui = self.gui.clone().ok_or_else(|| {
            anyhow!("mslicer-GUI läuft nicht mit --live auf Port {} und kein Pfad bekannt (MSLICER_GUI setzen)", self.port)
        })?;
        let running = self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if !running {
            let child = Command::new(&gui)
                .arg("--live")
                .env("MSLICER_LIVE_PORT", self.port.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("mslicer starten: {}", gui.display()))?;
            self.child = Some(child);
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if self.try_connect() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        bail!("mslicer gestartet, aber Port {} antwortet nicht", self.port)
    }

    fn send(&mut self, cmd: Value) -> Result<()> {
        self.ensure()?;
        let res = (|| -> Result<()> {
            let (w, r) = self.conn.as_mut().unwrap();
            writeln!(w, "{cmd}")?;
            w.flush()?;
            let mut line = String::new();
            if r.read_line(&mut line)? == 0 {
                bail!("Verbindung geschlossen");
            }
            let line = line.trim();
            if line == "ok" {
                Ok(())
            } else {
                bail!("mslicer: {}", line.strip_prefix("err ").unwrap_or(line))
            }
        })();
        if res.is_err() {
            self.conn = None; // nächster Aufruf verbindet neu
        }
        res
    }

    /// Fehlertolerant: protokolliert nur.
    fn soft(&mut self, r: Result<()>) {
        match r {
            Ok(()) => self.last_error = None,
            Err(e) => {
                eprintln!("live: {e:#}");
                self.last_error = Some(format!("{e:#}"));
            }
        }
    }

    pub fn status_line(&mut self, text: &str) {
        if !self.enabled {
            return;
        }
        let r = self.send(json!({"cmd": "status", "text": text}));
        self.soft(r);
    }

    pub fn scene(&mut self, title: &str, scene: &LiveScene) {
        if !self.enabled {
            return;
        }
        let r = self.scene_inner(title, scene);
        self.soft(r);
    }

    fn scene_inner(&mut self, title: &str, scene: &LiveScene) -> Result<()> {
        let objects = &scene.objects;
        std::fs::create_dir_all(&self.dir)?;
        self.seq += 1;
        let mut files = Vec::new();
        let mut models = Vec::new();
        for (i, o) in objects.iter().enumerate().filter(|(_, o)| !o.mesh.faces.is_empty()) {
            let p = self.dir.join(format!("scene-{:04}-{i}.stl", self.seq));
            meshkit::stl::write_binary(&p, &o.mesh)?;
            let mut m = json!({"name": o.name, "path": p, "color": o.color});
            if let Some(role) = o.role {
                m["role"] = json!(role);
            }
            models.push(m);
            files.push(p);
        }
        let mut cmd = json!({"cmd": "scene", "title": title, "models": models});
        if let Some(r) = scene.rotation_deg {
            cmd["rotation_deg"] = json!(r);
        }
        if let Some(n) = scene.supports {
            cmd["supports"] = json!(n);
        }
        if let Some((res, size)) = self.platform {
            cmd["platform"] = json!({"resolution_px": res, "size_mm": size});
        }
        let r = self.send(cmd);
        // alte Szene-Dateien erst nach Bestätigung löschen (GUI hat sie dann geladen)
        if r.is_ok() {
            for f in std::mem::replace(&mut self.last_files, files) {
                let _ = std::fs::remove_file(f);
            }
        }
        r
    }

    /// Ergebnis-Karte für einen Reiter (`None` leert sie). Ältere GUIs ohne `card` antworten mit
    /// einem Fehler – der landet nur in `last_error`.
    pub fn card(&mut self, tab: &str, card: Option<Value>) {
        if !self.enabled {
            return;
        }
        let mut cmd = card.unwrap_or_else(|| json!({"tab": tab, "title": "", "blocks": []}));
        cmd["cmd"] = json!("card");
        let r = self.send(cmd);
        self.soft(r);
    }

    pub fn sliced(&mut self, path: &Path) {
        if !self.enabled {
            return;
        }
        let r = self.send(json!({"cmd": "sliced", "path": path}));
        self.soft(r);
    }
}

impl Drop for LiveLink {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `<repo>/target/release/mslicer-mcp` → `<repo>/../upstream/target/release/…`;
/// bevorzugt das App-Bundle (`scripts/bundle_macos_ai.sh`), sonst das nackte Binary.
fn default_gui() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let repo = exe.parent()?.parent()?.parent()?;
    let rel = repo.parent()?.join("upstream/target/release");
    let bundle = rel.join("mslicer-ai.app/Contents/MacOS/mslicer");
    Some(if bundle.exists() { bundle } else { rel.join("mslicer") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Fake-GUI: nimmt Befehle an, antwortet `ok`, prüft dass STL-Dateien existieren.
    fn fake_gui() -> (u16, mpsc::Receiver<Value>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut w = s.try_clone().unwrap();
                for line in BufReader::new(s).lines() {
                    let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
                    let ok = v["models"].as_array().is_none_or(|ms| {
                        ms.iter().all(|m| Path::new(m["path"].as_str().unwrap()).exists())
                    });
                    writeln!(w, "{}", if ok { "ok" } else { "err missing file" }).unwrap();
                    tx.send(v).unwrap();
                }
            }
        });
        (port, rx)
    }

    #[test]
    fn pushes_scene_and_status() {
        let (port, rx) = fake_gui();
        let mut l = LiveLink::new(true, port, None);
        l.set_platform([15120, 6230], [211.68, 118.37, 220.0]);
        l.status_line("Hallo");
        let cube = meshkit::primitives::cuboid(meshkit::V3::zeros(), meshkit::V3::repeat(5.0));
        let scene = LiveScene {
            objects: vec![SceneObject { name: "Modell".into(), mesh: cube, color: [0.7, 0.7, 0.7], role: Some("model") }],
            rotation_deg: Some([138.0, -33.0, -76.0]),
            supports: Some(44),
        };
        l.scene("Test", &scene);
        assert!(l.status().last_error.is_none(), "{:?}", l.status());
        let a = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(a["cmd"], "status");
        let b = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(b["cmd"], "scene");
        assert_eq!(b["platform"]["resolution_px"], json!([15120, 6230]));
        assert_eq!(b["models"].as_array().unwrap().len(), 1);
        assert_eq!(b["models"][0]["role"], "model");
        assert_eq!(b["rotation_deg"], json!([138.0, -33.0, -76.0]));
        assert_eq!(b["supports"], 44);
    }

    #[test]
    fn disabled_or_unreachable_is_harmless() {
        let mut l = LiveLink::new(false, 1, None);
        l.status_line("x");
        assert!(l.status().last_error.is_none());
        let mut l = LiveLink::new(true, 1, None); // Port 1: niemand lauscht, keine GUI bekannt
        l.status_line("x");
        assert!(l.status().last_error.unwrap().contains("MSLICER_GUI"));
    }
}
