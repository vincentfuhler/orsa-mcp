//! End-to-End über das echte MCP-Protokoll (stdio, JSON-RPC, zeilengetrennt) –
//! genau so, wie Claude Code den Server startet.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_orsa-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("Server starten");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut c = Self { child, stdin, stdout, id: 0 };
        let init = c.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "0"}}),
        );
        assert_eq!(init["serverInfo"]["name"], "orsa");
        c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        c
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "Server hat stdout geschlossen");
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("kein JSON auf stdout: {e}: {line}"));
            if v.get("id") == Some(&json!(id)) {
                if let Some(e) = v.get("error") {
                    panic!("{method}: {e}");
                }
                return v["result"].clone();
            }
        }
    }

    /// Tool aufrufen; liefert (is_error, content[]).
    fn call(&mut self, name: &str, args: Value) -> (bool, Vec<Value>) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        (r["isError"].as_bool().unwrap_or(false), r["content"].as_array().cloned().unwrap_or_default())
    }

    fn call_json(&mut self, name: &str, args: Value) -> Value {
        let (err, c) = self.call(name, args.clone());
        assert!(!err, "{name}({args}) → Fehler: {c:?}");
        serde_json::from_str(c[0]["text"].as_str().unwrap()).unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn testdata() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("mslicer_mcp_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    for (n, m) in testmodels::all() {
        meshkit::stl::write_binary(dir.join(format!("{n}.stl")), &m).unwrap();
    }
    dir
}

#[test]
fn tools_listed() {
    let mut c = Client::start();
    let r = c.request("tools/list", json!({}));
    let mut names: Vec<&str> = r["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_holes",
            "analyze",
            "apply_orientation",
            "ask_choice",
            "edit_supports",
            "generate_supports",
            "live_view",
            "load_from_mslicer",
            "load_mesh",
            "mslicer_models",
            "mslicer_resins",
            "mslicer_visible_faces",
            "pick_visible_faces",
            "remove_holes",
            "render",
            "select_resin",
            "slice",
            "suggest_holes",
            "suggest_orientations",
            "support_risks"
        ]
    );
}

#[test]
fn load_analyze_suggest() {
    let dir = testdata();
    let mut c = Client::start();

    let info = c.call_json("load_mesh", json!({"path": dir.join("hollow_sphere.stl")}));
    assert_eq!(info["topology"]["watertight"], true);

    let a = c.call_json("analyze", json!({"rotation_deg": [0, 0, 0], "params": {"voxel_mm": 0.3}}));
    assert_eq!(a["closed_cavities"].as_array().unwrap().len(), 1, "{a:#}");
    assert!(!a["warnings"].as_array().unwrap().is_empty());

    c.call_json("load_mesh", json!({"path": dir.join("island_hook.stl")}));
    let a = c.call_json("analyze", json!({"params": {"on_plate": true, "voxel_mm": 0.25}}));
    assert_eq!(a["islands"]["count"], 1);

    c.call_json("load_mesh", json!({"path": dir.join("cup.stl")}));
    let s = c.call_json("suggest_orientations", json!({"n": 3}));
    let s = s.as_array().unwrap();
    assert_eq!(s.len(), 3);
    assert!(s[0]["score"].as_f64().unwrap() <= s[1]["score"].as_f64().unwrap());
    assert!(s[0]["metrics"]["suction_mm2"].as_f64().unwrap() < 50.0, "{:#}", s[0]);

    // Fehlerfälle kommen als Tool-Fehler zurück, nicht als Absturz
    let (err, _) = c.call("load_mesh", json!({"path": "/gibt/es/nicht.stl"}));
    assert!(err);
}

#[test]
fn supports_edit_render_slice() {
    let dir = testdata();
    let mut c = Client::start();
    c.call_json("load_mesh", json!({"path": dir.join("overhang.stl")}));
    c.call_json("analyze", json!({"rotation_deg": [0, 0, 0]}));
    let r = c.call_json("generate_supports", json!({"params": {"spacing_mm": 3.0}}));
    assert!(r["unsupported_islands"].as_array().unwrap().is_empty(), "{r:#}");
    let n = r["count"].as_u64().unwrap();
    let id = r["supports"][0]["id"].as_u64().unwrap();

    let r = c.call_json("edit_supports", json!({"ops": [{"op": "remove", "id": id}, {"op": "add", "x": 0.0, "y": 0.0}]}));
    assert_eq!(r["count"].as_u64().unwrap(), n);

    let k = c.call_json("support_risks", json!({"top": 3}));
    assert!(k["tag"].as_str().unwrap().ends_with(" · unkalibriert"), "{k:#}");
    assert!(k["zones"].as_array().unwrap().len() <= 3);
    assert!(k["min_hold_pct"].as_f64().unwrap() > 0.0);

    let (err, content) = c.call("render", json!({"views": ["iso", "bottom"], "size": 256}));
    assert!(!err);
    let imgs: Vec<&Value> = content.iter().filter(|c| c["type"] == "image").collect();
    assert_eq!(imgs.len(), 2);
    assert_eq!(imgs[0]["mimeType"], "image/png");

    let out = dir.join("overhang.goo");
    let rep = c.call_json("slice", json!({"profile": "elegoo-saturn-4-ultra-16k", "out": out}));
    assert_eq!(rep["verified"]["decoded"], true);
    assert_eq!(rep["verified"]["resolution"], json!([15120, 6230]));
    assert!(rep["verified"]["first_empty_layer"].is_null(), "{rep:#}");
    assert!(out.exists());

    let (err, _) = c.call("slice", json!({"profile": "elegoo-saturn-4-ultra-16k", "out": dir.join("x.ctb")}));
    assert!(err, "falsche Endung");
}
