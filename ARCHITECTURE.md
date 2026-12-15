# mslicer-ai – Architektur

Stand: 2026-12-07 · mslicer gepinnt auf `7378f5868e17dfc0d5c5e6c6be4fe4d7c7b0a645` (v0.10.1+)

## Leitidee

**Engine = Autopilot, Claude = Pilot.** Die Engine rechnet Geometrie und Kennzahlen deterministisch.
Claude wählt (Orientierung, Parameter), liest Instrumente (Analyse, Renders) und korrigiert gezielt
(`edit_supports`). Claude platziert keine Stützen roh auf dem Mesh.

```
STL ─► meshkit ─► orient ──(Rotation)──► analyze ─► supportgen ─► render (PNG) ─► Claude prüft
                                                       ▲   │                         │
                                                       └───┴── edit_supports ◄───────┘
                                                           │
                                                           └─► slice-bridge ─► mslicer ─► .goo ─► Rücklesen
```

## Crates

| Crate | Zweck | Hängt an mslicer? |
|---|---|---|
| `meshkit` | Mesh, STL-I/O, Primitive, Euler-Rotation, Vertikal-Ray-Index, Topologie-Check | nein |
| `testmodels` | eigene Testgeometrie (Würfel, Zylinder, Überhang, Insel-Haken, Hohlkugel, Becher ↑/↓) | nein |
| `analyze` | eigener Schicht-Rasterisierer (Nonzero-Winding), Inseln, Überhänge, Saugnäpfe, Harzfallen, geschlossene Hohlräume, Querschnitt/Abzugsfläche, Sichtflächen-Narben | nein |
| `orient` | Kandidaten (Fibonacci-Kugel + große Flächen + 30/45°-Kippungen), 2-stufiges Scoring | nein |
| `supportgen` | Punktstützen v0 + Raft, Insel-Verifikation, Edit-Operationen | nein |
| `holes` | Ablauf-/Belüftungslöcher: Vorschläge je Mulde (BVH-Strahlen, Sichtflächen meiden), Bohren per Mesh-Boolean (`manifold3d` → Manifold C++, statisch gelinkt) | nein |
| `render` | Software-Rasterizer → PNG mit Overlays | nein |
| `profile` | Drucker-/Belichtungsprofile (TOML, Pflichtfeld `source`, Pixelgröße berechnet) | nein |
| `slice-bridge` | **einzige** mslicer-Anbindung: Szene → `SliceConfig` → `Slicer::slice_raster` → `export_raster` → .goo, Rücklesen mit `goo_format` | **ja** |
| `mslicer-mcp` | MCP-Server (stdio, `rmcp` 3.12) + Sitzungszustand | ja (über bridge) |

### Warum eigener Rasterisierer in `analyze` statt mslicer?
1. Analyse braucht grobe, isotrope Raster (0,1–2 mm) für schnelles Scoring vieler Orientierungen; mslicer rastert in Druckerauflösung (14×19 µm, anisotrop).
2. Backend-Trennung: die Kern-Crates hängen nicht an mslicer und bleiben mit anderem Druck-Backend nutzbar.
3. Die Druckdatei entsteht trotzdem ausschließlich über mslicer → keine zweite Wahrheit beim eigentlichen Druck.

### Fork: nur für die GUI-Live-Ansicht (entschieden 2026-12-07)
Branch **`mslicer-ai-live`** im mslicer-Checkout (`../upstream`), privat gespiegelt nach
`<privates-Remote>/mslicer.git` (Remote `fork`; `main` dort = unveränderter Upstream-Stand, lokal folgt `main` weiter `origin` = GitHub). Grund: Der Nutzer soll live sehen, was Claude tut
(wie bei SolidCraft). Die mslicer-GUI hat keine Schnittstelle für Updates von außen – sie lädt Dateien nur beim Start
oder per Dialog. Der Fork ist bewusst klein (neues Modul `mslicer/src/system/live.rs`, ~18 Zeilen in bestehenden Dateien):
- `mslicer --live` lauscht auf `127.0.0.1:47830` (`MSLICER_LIVE_PORT`), JSON pro Zeile: `scene` (STL-Pfade im
  Plattform-Rahmen, ersetzt nur die eigenen Live-Modelle), `status` (Protokollfenster unten rechts), `sliced` (.goo laden), `clear`.
- Ohne `--live` verhält sich mslicer exakt wie Upstream → Rebase auf neue Upstream-Versionen bleibt einfach.
- Der MCP-Server (`crates/mslicer-mcp/src/live.rs`) pusht nach jedem Schritt Statuszeile und Szene; startet die GUI bei Bedarf selbst.

Slicing (`slice-bridge`) nutzt weiterhin **nur die öffentliche API** des unveränderten Upstream-Commits:
Alles läuft über die öffentliche API (`slicer::slicer::{Slicer, SlicerModel}`, `slicer::util::export_raster`,
`slicer::geometry::mesh::Mesh`, `goo_format::File`, `common::*`). Bezug als git-Dependency auf einen festen Commit.
Upstream-Befunde (Kandidaten für PRs statt Fork):
- `slicer`-CLI: `--position` wird in **Pixeln** interpretiert, nicht mm (Doku sagt sinngemäß mm).
- `slicer`-CLI: Warnung „Model extends outside of print volume“ erscheint immer (Bounds vor dem Verschieben geprüft).
- `tools::supports` (mslicer-eigene, experimentelle Auto-Stützen) enthält einen markierten Transformationsfehler; wird von uns nicht genutzt.

## Koordinaten & Konventionen
- Einheiten mm, Grad.
- Rotation: Euler `[x, y, z]` in Grad, **R = Rz·Ry·Rx** – identisch zu mslicer (`Matrix4::from_euler_angles`) und `slicer --rotation`.
- **Analyse-Rahmen** (alles, was Claude sieht und editiert): rotiertes Modell, XY auf Bounding-Box-Mitte, tiefster Punkt z = 0.
- **Druck-Rahmen**: Plattform z = 0; Modell um `raft_thickness + lift` angehoben (`model_z_offset_mm` im SupportReport); XY-Ursprung = Plattformmitte (+ `offset_mm` beim Slicen).
- Physik-Richtung: Bottom-up-Drucker. Modell-+Z = weg von der Plattform. Beim Hängen zeigt Modell-+Z in der Welt nach **unten** → Harzfallen werden „von oben nach unten“ gesucht.

## Algorithmen (v0)
**Raster:** Schnitt je Schicht bei `(k+0.5)·layer`, Segmente aus Dreiecken, Orientierung aus Flächennormale, Scanline mit Nonzero-Winding (überlappende Hüllen = Vereinigung, invertierte Innenhüllen = Hohlraum).

**Inseln:** 8er-Zusammenhangskomponenten fester Pixel je Schicht; Insel = keine Überlappung mit der Schicht darunter (Schicht 0: nur Insel, wenn nicht auf Plattform).

**Leerräume (Union-Find über Schichten, 4er-Nachbarschaft):**
- *Saugnapf*: Pass bottom-up. Ein in der aktuellen Schicht seitlich umschlossenes Loch, dessen Leerraum über alle bisher gedruckten Schichten keine Verbindung nach außen hat → abgeschlossene Tasche an der FEP. Plattform zählt als Wand (Teil direkt auf Plattform) bzw. offener Raum (angehoben).
- *Harzfalle*: derselbe Pass top-down (Schwerkraft beim hängenden Teil).
- *Geschlossener Hohlraum*: nach Bottom-up-Pass inkl. offener Schicht über dem Teil weiterhin unbelüftet.

**Abzugskraft-Proxy:** `max_peel_area_mm2` = max über Schichten (Querschnitt + Saugnapf-Lochfläche). Grober Proxy – Kippwanne (Saturn 4 Ultra) reduziert reale Kräfte, Kalibrierung über Testdrucke offen.

**Orientierung:** Stufe 1 billig (Dreiecke): Überhangfläche, Sichtflächen-Überhang, Höhe, Fläche ∥ FEP. Stufe 2 für die besten 3n: volle Analyse auf grobem Raster. Score = Σ Gewicht·normierte Kennzahl, Gewichte über `constraints.weights` steuerbar.

**Stützen v0:** hexagonales XY-Raster (`spacing_mm`), senkrechte Strahlen; jeder Eintritt von unten in eine stützpflichtige Fläche → Stütze (Spitze/Schaft/Fuß), Landung auf Raft oder Modell. Keine Stützen in geschlossenen Hohlräumen. Danach Raster-Verifikation von Modell+Stützen bei ≤ 0,1 mm; jede Restinsel bekommt eine Stütze am Ankerpixel (≤ 4 Runden). Raft = konvexe Hülle der Füße + Rand.

Quellen/Abgrenzung: eigene Herleitung. Für spätere Baumstützen: Vaněček et al., „Clever Support: Efficient Support Structure Generation for Digital Fabrication“ (2014). **Kein Code aus PrusaSlicer/UVtools (AGPL) kopiert oder portiert**, auch keine Profildateien.

## Lizenz – entschieden: GPL-3.0-only (Option A, 2026-12-07)

Das ganze Repo steht unter **GPL-3.0-only** (`LICENSE`), passend zu mslicer (`msla_format` explizit GPL-3.0-only).
- Folge: Upstream-Code aus mslicer darf überall einfließen; die Kern-Crates sind nicht in geschlossener Software nutzbar.
- Die technische Trennung (nur `slice-bridge` linkt mslicer) bleibt trotzdem bestehen – sie hält die Analyse unabhängig vom Druck-Backend.
- Abhängigkeiten (rmcp Apache-2.0, nalgebra Apache-2.0, image/serde/rayon/tokio/schemars/toml/base64 MIT bzw. MIT/Apache) sind GPLv3-kompatibel. `holes` nutzt `manifold3d` 0.5.1 (Apache-2.0) mit `manifold3d-sys` 4.0.1 (Apache-2.0 AND MIT AND Apache-2.0 WITH LLVM-exception), das Manifold v4.0.0 (Apache-2.0) beim ersten Build per git + CMake aus den Quellen baut (Netz nötig, C++-Toolchain) und statisch linkt.
- Weiterhin tabu: Code/Profile aus PrusaSlicer und UVtools (AGPL) sowie fremde Modelle mit unklarer Lizenz.

## Roadmap
1. Baumstützen + Querstreben (lange Stützen > 40 mm), Stützendurchmesser nach Last (Querschnitt darüber).
2. Kantenstützen (Überhangkanten, „lowest points“ unterhalb Rasterweite) – heute nur über Inselverifikation.
3. ~~Ablauf-/Belüftungslöcher~~ erledigt (`holes`, MCP `suggest_holes`/`add_holes`/`remove_holes`, ORSA `set_holes`); manuelles Setzen/Verschieben folgt mit dem Bedienkonzept.
4. Hohlräume erzeugen (Hollowing) mit Wandstärke.
5. Mehrere Teile / Plattform-Layout.
6. Abzugskraft-Modell mit Kippwanne kalibrieren (Testdrucke, Kraft-/Fehlerprotokoll).
7. Profil-Kalibrierung Belichtung für die verwendeten Harze.
