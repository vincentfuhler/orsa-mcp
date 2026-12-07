# Lokales Setup (macOS)

## 1. Toolchain
```bash
xcode-select --install
```
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy,rustfmt
```
```bash
source "$HOME/.cargo/env"
```

> **Gatekeeper:** Die Release-Downloads von mslicer auf GitHub sind nicht signiert/notarisiert und werden von macOS blockiert.
> Lokal mit `cargo` gebaute Binaries tragen kein Quarantäne-Attribut und starten ohne Rückfrage – deshalb selbst bauen.
> Nur falls ein kopiertes Binary doch blockiert wird: `xattr -d com.apple.quarantine <datei>`.

## 2. Bauen & testen
```bash
cd ~/code/mslicer/mslicer-ai
```
```bash
cargo test --workspace
```
```bash
cargo build -r -p mslicer-mcp
```
Das Binary liegt danach unter `target/release/mslicer-mcp`. Der erste Build lädt mslicer (git, fester Commit) und braucht ~1–2 min.

Testmodelle als STL erzeugen (optional, z. B. zum Ausprobieren in Claude Code):
```bash
cargo run -r -p testmodels -- testdata
```

Original-mslicer (GUI/CLI) separat, falls gewünscht:
```bash
cd ~/code/mslicer/upstream && cargo build -r -p mslicer -p slicer -p goo_format
```

## 3. MCP-Server in Claude Code registrieren
Für alle Projekte (User-Scope):
```bash
claude mcp add --scope user mslicer-ai -- "$HOME/code/mslicer/mslicer-ai/target/release/mslicer-mcp"
```
Prüfen:
```bash
claude mcp list
```
In Claude Code danach `/mcp` → `mslicer-ai` sollte „connected“ mit 7 Tools zeigen.

Nach jedem `cargo build -r` ist die neue Version aktiv, sobald Claude Code den Server neu startet (`/mcp` → reconnect oder neue Sitzung).

## 4. Erster Lauf
In Claude Code, im Verzeichnis `mslicer-ai` (damit `CLAUDE.md` greift):

> Lade testdata/island_hook.stl, schlag 3 Orientierungen vor, nimm die beste, generiere Stützen, zeig mir iso + front und slice nach out/hook.goo.

## 5. Fehlersuche
- Server startet nicht: Binary direkt aufrufen – `target/release/mslicer-mcp --version`.
- stdout ist das MCP-Protokoll; Logs gehen nach stderr.
- Belichtungswerte im Profil sind **Platzhalter** → vor dem ersten echten Druck kalibrieren (`profiles/elegoo-saturn-4-ultra-16k.toml`, Sektion `[exposure]`).
