# Konzept Stützen v2 – ein Modell, lastbasierte Dichte, Risikokarte

Stand 2026-12-15 · Entwurf, nichts umgesetzt · Bezug: `crates/supportgen`, `crates/analyze`, ORSA `core/project/supports.rs`, `system/live.rs`

## Befund (Ist)

| # | Befund | Ursache im Code |
|---|---|---|
| 1 | Würfel 2,3 cm³ auf der Ecke, Flächen 51–57° geneigt: **1 Stütze** bei `critical_angle_deg = 40`, 79 bei 60° | `overhang_mask` ist binär (`-n.z > cos θ_krit`). 54,7°-Flächen gelten als selbsttragend → kein Rasterpunkt. Die Inselprüfung findet nur die Ecke → 1 Insel-Stütze. Bei 60° springt alles auf einmal auf volle Dichte. Die Abzugsfläche in der Mitte (Sechseck ≈ 1,3·a² ≈ 225 mm²) hängt an **einer** 0,35-mm-Spitze (0,1 mm²). |
| 2 | Zwei Stützenwelten | Engine: `SupportSet` → ein Netz „Stützen + Raft“ (`role: "supports"`), in ORSA ein gewöhnliches Modell, nicht editierbar. ORSA: `tools::supports` (eigene Auto-Platzierung, Transformationsfehler markiert „↓ incorrect!“, nicht in der Projektdatei gespeichert). |
| 3 | Dichte konstant | Hex-Raster in XY mit `spacing_mm`; steile Flächen bekommen in XY-Projektion sogar *weniger* Punkte. |
| 4 | Maße nicht lastabhängig | `tip/shaft_diameter_mm` global; `SetSize` nur manuell. |
| 5 | Kräfte fließen nicht ein | `max_peel_area_mm2`, Saugnäpfe stehen in `Analysis`, `supportgen` liest sie nicht. |
| 6 | Prüfung nur topologisch | `verify` = „jede Insel verbunden ja/nein“. Eine Spitze unter 225 mm² besteht. |
| 7 | Claude als Prüfer blind für Last | Karte „Halt“ zeigt Anzahl/Inseln/Längste Stütze; Claude kann nur Parameter + `edit_supports`. |

## 0. Ziel und Leitplanken

**Ziel:** Ein Stützenmodell, das die Engine deterministisch und lastgerecht erzeugt, ORSA einzeln editiert und speichert, und das Claude anhand einer Risikokarte mit wenigen gezielten Eingriffen prüft.

- Engine = Autopilot (deterministisch, testbar). Claude = Pilot/Prüfer: Lage, Preset, Parameter, ≤ ~10 Edit-Ops pro Runde, nie Stützen in großer Zahl einzeln.
- Nichts ungefragt slicen/drucken, keine Profile ändern. Ergebnis heißt „theoretisch druckbar“.
- GPL-3.0-only. Kein Code aus PrusaSlicer/UVtools (AGPL); Herleitung aus Statik (Zug-/Knickstab), Poisson-Disk-Sampling (Bridson 2007), Vaněček et al. 2014 und eigenen Überlegungen.
- Schwellen sind **Startwerte** und werden kalibriert (E).

## A. Ein Stützenmodell

### A1 Datenmodell (Engine, `supportgen::model`)

```rust
pub struct Support {
    pub id: u32,
    pub contact: [f32; 3],          // Analyse-Rahmen (rotiert, XY zentriert, z_min = 0)
    pub tip_dir: Option<[f32; 3]>,  // None = senkrecht; Some = Spitze entlang -Normale, dann Knie
    pub landing: [f32; 3],          // z < 0 = Raft
    pub on_model: bool,
    pub tip_d: f32, pub shaft_d: f32, pub base_d: f32,
    pub source: Source,             // Overhang | Minimum | Edge | Island | Peel | User | Claude
    pub group: Option<u32>,         // Zone/Insel/Streben-Verbund
    pub locked: bool,               // vom Nutzer/Claude gesetzt → bleibt bei Neu-Generieren
}
pub struct Brace { pub a: u32, pub b: u32, pub z: [f32; 2], pub d: f32 }
pub struct Raft { pub thickness: f32, pub margin: f32, pub lift: f32 }   // separat, aus Füßen abgeleitet
pub struct SupportSet { pub rotation_deg: [f32; 3], pub params: SupportParams,
                        pub supports: Vec<Support>, pub braces: Vec<Brace>, pub raft: Raft, pub rev: u64 }
```

Der Analyse-Rahmen ist modell-lokal nach der Drehung: XY-Verschieben des Modells verschiebt die Stützen ohne Neurechnung; Drehung um Z dreht sie mit; Drehung um X/Y verwirft sie (wie heute in ORSA). Geometrie entsteht **nur** in `supportgen::print_meshes(set)` – dieselbe Funktion für Verifikation, Engine-Slice und ORSA-Anzeige/Slice. Zusätzlich `face_ranges` je Stütze (für Picking in ORSA).

### A2 Anbindung – Optionen

| Option | Beschreibung | + | − |
|---|---|---|---|
| **P1 Liste statt Mesh** | Live-Befehl `supports` mit JSON-Liste; ORSA baut das Netz selbst (eigener Builder) | kleiner Fork-Eingriff, keine neue Abhängigkeit | zwei Geometrie-Implementierungen → Verifiziertes ≠ Gedrucktes; „Generieren“ im Menüband braucht weiter Claude oder `tools::supports` |
| **P2 Engine-Crates in ORSA** | ORSA hängt (git-rev-gepinnt) an `supportgen` + `analyze` + `meshkit`; generiert, prüft, baut Netz lokal; Live-Kanal überträgt nur Liste + rev | eine Geometrie, ein Generator, Menüband ohne Claude, Risikokarte lokal berechenbar | Fork-Diff wächst, Versions-Kopplung App ↔ Engine, Mesh-Konvertierung `meshkit::Mesh` ↔ `slicer::Mesh` |
| P3 Engine komplett in ORSA (MCP im App-Prozess) | | ein Prozess | großer Umbau, Upstream-Rebase schwer; nicht jetzt |

**Empfehlung: P2 mit Listen-Protokoll aus P1.** Backend-Trennung bleibt gewahrt: Die Kern-Crates hängen weiterhin nicht an mslicer (Richtung ORSA → Engine-Crates ist neu, nicht umgekehrt); `slice-bridge` bleibt die einzige Stelle, an der die Engine mslicer linkt. Lizenz unkritisch (beide GPL-3.0-only). Der Fork-Code bleibt in eigenen Modulen (`core/project/supports.rs` ersetzt, `tools::supports` im Menüband nicht mehr benutzt) → Rebase einfach. Versionsschutz: `supportgen::GEOMETRY_VERSION` im Protokoll; Abweichung → Warnung in der Halt-Karte.

### A3 Protokoll und Quelle der Wahrheit

**Quelle der Wahrheit = ORSA-Projekt** (je Modell ein `SupportSet` mit `rev`). Die Engine-Sitzung hält eine Kopie und synchronisiert optimistisch:

```jsonc
// Engine → ORSA (nach generate/edit), ORSA wendet als EINEN Verlaufsschritt an
{"cmd":"supports","model":17,"base_rev":7,"geometry":3,
 "set":{"rotation_deg":[45,35.3,0],"raft":{...},"supports":[{"id":1,"c":[..],"l":[..],"t":0.35,"s":0.9,"b":2.0,"src":"overhang","g":3}], "braces":[...]},
 "risks":{...}}                    // optional, siehe C
// Antwort: ok {"rev":8}  |  err {"conflict":true,"rev":9}  → Engine holt Stand, wiederholt
// Engine → ORSA (Anfrage, vor jedem edit/risks/slice)
{"cmd":"get_supports","model":17}  // ok {"rev":9,"set":{...},"changed_by":"user"}
```

`scene` sendet kein Stützen-Netz mehr (Rolle `supports` entfällt; für alte GUIs Fallback auf Netz). Session-Seite: `Session::sync_supports()` vor `edit_supports`, `support_risks`, `slice`; geänderte Nutzerstützen werden `locked`.

### A4 Bearbeiten in ORSA

| Aktion | Umsetzung |
|---|---|
| Auswählen | Picking über `face_ranges` (heute `FaceMap`), Mehrfachauswahl wie `selected_supports` |
| Verschieben | Kontakt auf der Oberfläche ziehen → lokal `EditOp::Move` (gleiche Logik wie Engine: `probe` unter neuem Punkt) |
| Löschen / Hinzufügen | `EditOp::Remove` / `Add` (Werkzeug „Stütze setzen“ bleibt, nutzt Engine-`probe`) |
| Größe | `SetSize` über Auswahl-Leiste |
| ⌘Z | neuer `Action::Supports { model, before: SupportSet }` (Snapshot, wenige 10 kB) |
| Neu generieren | behält `locked`-Stützen, Sperrradius 1 mm um sie |
| Speichern | eigener Endabschnitt in der Projektdatei wie Sichtflächen (`orsa_supports`, versioniert, serde/bincode) – kein Bump der Upstream-`VERSION` |
| Slicen in ORSA | `runner.rs` nimmt `print_meshes(set)` statt `Supports::mesh()` |

Menüband „Stützen generieren“ ruft `supportgen::generate(preset)` als Task – identisches Ergebnis wie Claudes `generate_supports` bei gleichen Parametern.

## B. Lastbasierte Dichte

### B1 Bedarf statt Binärschwelle

θ = Neigung zur Horizontalen (0° = flach nach unten). Gewicht fällt weich ab:

```rust
fn need(theta: f32, crit: f32, soft: f32) -> f32 { ((soft - theta) / (soft - crit)).clamp(0.0, 1.0) }
// lokaler Abstand auf der FLÄCHE (nicht XY): s(x) = s0 / sqrt(need).max(0.33)  → max 3·s0
// Poisson-Disk auf Überhangflächen mit variablem Radius; need < 0.1 → keine Flächenstütze
```

Würfel auf Ecke (θ = 54,7°, crit 40, soft 65): need = 0,41 → s ≈ 3,9 mm → ~40 Stützen auf 522 mm² (statt 1 bzw. 79).

### B2 Punkte, die das Raster verpasst

- **Lokale Minima:** Vertex tiefer als sein 1-Ring (Toleranz 0,05 mm), nicht auf Plattform → immer Stütze (Quelle `Minimum`). Würfel-Ecke.
- **Abwärts-Kanten:** Kante mit beiden Nachbarflächen nach unten und Kantensteigung < θ_soft → Stützen entlang der Kante im Abstand `s_edge = 0,8·s0` (Quelle `Edge`).

### B3 Lastnachweis je Schicht (Kern der Verbesserung)

Abzugslast in Schicht k: `A_peel[k] = Querschnitt[k] + Saugnapf[k]` (aus `analyze`, volle Auflösung statt 48er-Profil). Tragfähigkeit = Summe Spitzenquerschnitte aller Kontakte unterhalb:

```rust
// Halt-Quote q(z) = Σ_{c.z ≤ z} π/4·tip_d² / A_peel(z)   – muss ≥ q_min sein
for k in 0..layers {
    let deficit = q_min * a_peel[k] - cap_below(z(k));
    if deficit > 0.0 {
        // 1. Kandidaten in Band [z_k - h_band, z_k] auf Flächen mit need > 0 oder θ < θ_soft+10°,
        //    farthest-point zu bestehenden Kontakten → Quelle `Peel`
        // 2. reicht nicht: tip_d der Stützen darunter bis tip_d_max erhöhen
        // 3. reicht nicht: Zone rot melden (Kippen / anderes Preset)
    }
}
```

Würfel: 1 Spitze → q = 0,04 % (rot); 40 Spitzen → 1,7 % (grün). Referenz: 20×20-Platte flach, Standard (70 × 0,35 mm) → 1,7 %.

### B4 Maße nach Last und Länge

| Größe | Regel (Startwerte) |
|---|---|
| Spitzen-Ø | Einzugsfläche `A_trib` (Überhang-Samples dem nächsten Kontakt zuordnen): `tip_d = clamp(sqrt(4·q_min·A_trib/π), d_min, d_max)` → 6,25 mm² ↦ 0,35 mm |
| Schaft-Ø | Schlankheit `λ = L_eff/shaft_d ≤ λ_max` (25) → `shaft_d = max(bisher, L_eff/λ_max)`, auf 0,05 mm aufgerundet; `L_eff` = größte freie Länge zwischen Landung, Strebenknoten und Kontakt. Wächst nur: `SetSize` darf dicker, nie dünner als die Regel; `generate` beginnt beim Preset |
| Querstreben | ab L > `brace_min_length_mm` (Preset), siehe Streben-Schema unten; nach jeder Änderung neu erzeugt, nicht editierbar, nur über Stützen-IDs verknüpft |
| Fuß | `base_d = max(base_diameter_mm; 2,0; 2,2·shaft_d)` – von der Geometrie immer erzwungen (auch Claude-Edits, alte Daten); Raft-Rand bleibt |
| Raft | je Fuß-Gruppe eine konvexe Hülle statt einer Hülle um alle Füße, siehe unten |
| Mindestanzahl je Insel | A < 1 mm² → 1; < 4 mm² → 2; sonst 3 (nicht kollinear) |
| Steile Kontakte (θ > 45°) | `tip_dir` = −Normale, Knie, dann senkrecht (gegen Abrutschen) |

**Streben-Schema (umgesetzt, `supportgen::braces`, Startwerte):**
1. Lange Stützen (L > `brace_min_length_mm`), längste zuerst: Eine Stütze höchstens 3 mm neben einem Knoten wird **Hänger**, sonst **Knoten**. In dichten Feldern ist so etwa jede zweite bis dritte Stütze Knoten.
2. Knoten: je Gruppe ein **minimaler Spannbaum** über Kanten von 2–8 mm (im Mittel 1 Partner). Dazu je Gruppe ⌈Knoten/10⌉ **Querkanten**: Richtung ≥ 45° gegen alle Baumkanten an beiden Enden, Mitten ≥ 15 mm auseinander. Ein Baum allein kann eine Linie sein (quer dazu frei); etwa eine Querkante je 40 mm Feld bindet die Gruppe flächig und kostet ~10 % mehr Streben.
3. Je Kante **Zickzack**: eine Diagonale je 8-mm-Feld, abwechselnd a→b und b→a. Das ist ein Warren-Fachwerk mit den Schäften als Gurten; bei ≤ 8 mm Abstand ist jede Diagonale ≥ 45° steil, also selbsttragend. Je Schaft ein Knoten alle 16 mm → λ ≤ ~20 bei 0,9 mm. **Keine waagrechten Streben:** Das Zickzack ist schon ein Dreiecksverband; eine Waagrechte wäre eine freitragende Brücke und kostet Harz, ohne die Knotenabstände zu verkürzen.
4. Hänger: am nächsten Knoten (2–8 mm) mit einer ansteigenden Diagonale in jedem zweiten Feld (Knoten am Hänger alle 16 mm). Ohne Knoten in Reichweite: Schaft nach λ.
5. Knoten auf gemeinsamem Höhenraster ab Raft-Oberkante + 1,5 mm. Streben-Ø 0,7 · Preset-Schaft (≥ 0,5 mm). Eine Strebe, die dem Modell näher als 0,5 mm kommt (Modellraster), entfällt.

Richtwert: Streben ≈ 0,6–0,7 × lange Stützen × Felder (≤ 1,5 × lange Stützen × Felder/2). Tablett 100×70×20 in Lage A: 1.647 Stützen, 1.404 lang, 3.559 Streben (vorher als X mit 2 Partnern: 13.270).

**Raft je Gruppe (umgesetzt, `geometry::raft_outlines`):**
- Pads = Fuß-Radius + Rand. Zwei Füße sind Nachbarn, wenn der Spalt zwischen ihren Pads ≤ 2 mm ist. Begründung: Engere Spalte sind kaum zu reinigen, eine gemeinsame Platte hält besser als Einzelpads.
- Gruppen entstehen nach Kruskal, kürzeste Abstände zuerst. Vereinigt wird nur, wenn die gemeinsame Hülle kaum wächst: Zuwachs ≤ Steg über den Spalt + ¼ der kleineren Hülle. Gerade Reihen und Felder werden eine Platte; L- und Ring-Formen zerfallen in mehrere Hüllen (kein Teppich über leerer Grundfläche).
- Einzelne Füße bekommen ein rundes Pad (12-Eck).

### B5 Presets

| Wert | Fein | Normal | Schwer |
|---|---|---|---|
| tip_d min/max | 0,25/0,35 | 0,30/0,50 | 0,40/0,70 |
| shaft_d | 0,6 | 0,9 | 1,2 |
| s0 | 2,0 | 2,5 | 2,5 |
| θ_crit / θ_soft | 40/65 | 40/65 | 45/70 |
| q_min | 1,0 % | 1,5 % | 2,5 % |
| λ_max / Streben ab | 25 / 20 mm | 25 / 15 mm | 25 / 12 mm |
| lift | 4 | 5 | 6 |

`SupportParams { preset: Preset, ..overrides }` – Claude wählt Preset, ändert nur einzelne Werte.

λ_max = 25 für alle Presets (ursprünglich 35/30/25): Die Risikokarte (C1) färbt Schlankheit > 25 gelb. Mit einem höheren λ_max würde die Engine selbst gelbe Zonen erzeugen, und Claude würde Schäfte per `SetSize` verdicken. 8 mm Feld bzw. 16 mm Knotenabstand bleiben bei 0,9 mm Schaft weit darunter (8,9 bzw. 17,8). Fein (0,6 mm) braucht bei 16 mm Knotenabstand rechnerisch 0,65 mm; das regelt der Schaft nach Länge.

### B6 Testfälle (`testmodels`, je Preset Normal)

| Fall | Erwartung |
|---|---|
| Würfel 13,2 mm auf Ecke (`rot = [45, 35.26, 0]`) | ≥ 30 Stützen, 1 `Minimum`, `Edge` an 3 Unterkanten, q(z) ≥ q_min überall |
| flache Platte 40×40×2, 0° / 30° gekippt | 0°: q ≥ q_min, `tip_d` gleichmäßig; 30°: weniger Stützen, keine rote Zone |
| Schale (Becher ↓, offen) | Saugnapf erhöht A_peel → zusätzliche `Peel`-Stützen am Rand unterhalb der Napf-Höhe |
| Haken (`island_hook`) | Zahn ≥ 2 Stützen (Mindestanzahl), Spannweite grün |
| Regression | 40°/60°-Sprung: Anzahl wächst monoton und ohne Sprung > Faktor 3 |

## C. Risikokarte

### C1 Kennzahlen und Ampel (Startwerte, kalibrierbar je Harz)

| Kennzahl | Grün | Gelb | Rot |
|---|---|---|---|
| Kragarm/Spannweite: max. Abstand Überhang-Pixel → nächster Halt (Distanztransformation je Schicht) | ≤ 1,5 mm | ≤ 3 mm | > 3 mm |
| Fläche je Spitze `A_trib / A_tip` (≙ 1/q lokal) | ≤ 70 | ≤ 130 | > 130 |
| Schlankheit `L_eff/shaft_d` | ≤ 25 | ≤ 40 | > 40 |
| Lange Stützen (Kontakt → Landung, auch mit Streben; aus CLAUDE.md) | < 40 mm | 40–60 mm | > 60 mm → kippen |
| Halt-Quote q(z) in kritischer Höhe | ≥ q_min | ≥ q_min/2 | < q_min/2 |
| Kontakt auf Sichtfläche | 0 | – | > 0 (ohne Zustimmung) |
| Insel ohne Halt | 0 | – | > 0 |

### C2 Ausgabe

```rust
pub struct RiskMap { pub level: Level, pub zones: Vec<RiskZone>, pub layers: Vec<[f32; 2]> /* z, q */, pub thresholds: RiskThresholds }
pub struct RiskZone { pub id: u32, pub kind: RiskKind, pub level: Level, pub value: f32, pub limit: [f32; 2],
                      pub at_mm: [f32; 3], pub z_mm: [f32; 2], pub faces: Vec<u32>, pub supports: Vec<u32>,
                      pub fix: Fix /* AddNear{..} | Thicken{ids} | Brace{ids} | Tilt | AskUser */ }
```

- Engine: `supportgen::risks(&m, &set, &analysis) -> RiskMap` (gleiche Funktion in ORSA, P2).
- ORSA: Overlay „Risiken“ (Flächen gelb/rot je Dreieck, Stützen eingefärbt, Grün ungefärbt), ausblendbar; Halt-Karte mit Tag Bestanden/Prüfen/Kritisch und Top-3 („Spannweite 4,2 mm unten links · Zeigen“) → Kamera fährt auf `at_mm`, Zone blinkt.
- Claude: Werkzeug `support_risks { top?: n }` → kompakte Zonenliste mit `fix`-Vorschlag und fertigen `EditOp`s.

## D. Claude als Prüfer

**Ablauf**
1. Sichtflächen per Klick (`pick_visible_faces`) → `mslicer_visible_faces`.
2. Lage: `suggest_orientations` → Vorschau via `analyze` → Nutzer übernimmt.
3. Preset wählen (aus Größe/Volumen/Analyse: Fein < 2 cm³ filigran, Schwer > 30 cm³ oder A_peel > 1500 mm²).
4. `generate_supports { preset }` → `support_risks`.
5. Rot vorhanden → max. ~10 gezielte Ops aus `fix` (oder Parameter/Preset ändern und neu generieren, wenn > 10 nötig). 2. Runde max.; danach Lage ändern oder Nutzer fragen.
6. Kurze Begründung (1–3 Sätze, Zahlen), dann „theoretisch druckbar“ bzw. offene Punkte. Kein Slicen ohne Auftrag.

**Vorschlag `CLAUDE.md`, Abschnitt Ablauf, Punkt 4–6 ersetzen** (nicht angewendet):

```text
4. generate_supports({preset}) – Preset nach Teil: Fein/Normal/Schwer. Danach support_risks.
5. Rote Zonen: zuerst Parameter/Preset (neu generieren), dann ≤ 10 Ops aus `fix`. Gelb nur nennen.
   Gesperrte (vom Nutzer geänderte) Stützen nicht entfernen/verschieben ohne Rückfrage.
6. Nach 2 Runden weiter rot → Lage oder Preset vorschlagen (ask_choice), nicht weiter editieren.
Schwellen: Halt-Quote q(z) ≥ q_min, Spannweite ≤ 3 mm, Schlankheit ≤ 40 (Startwerte).
```

**Vorschlag `prompts/chat.md`, neuer Abschnitt „Stützen“:**

```text
- Stützen sind in ORSA einzeln editierbar; Änderungen des Nutzers haben Vorrang. Vor jeder
  Korrektur gilt der aktuelle Stand aus ORSA (das Werkzeug holt ihn selbst).
- Ergebnis kurz: „42 Stützen, 1 Zone gelb (lange Stütze hinten), sonst grün – theoretisch druckbar.“
  Risiken nicht aufzählen, die Halt-Karte zeigt sie; auf „Zeigen“ nicht hinweisen.
- Nie „druckfertig“ oder „sicher“ sagen.
```

**Grenzen:** kein FEM, Abzugskraft nur als Flächen-Proxy (Kippwanne, Harzviskosität, Belichtung unberücksichtigt), Schwellen unkalibriert, Claude sieht Geometrie nur über Kennzahlen + Renders.

## E. Kalibrieren (spätere Stufe)

- Testkörper (eigene `testmodels`): Kragarm-Treppe (1–6 mm), Platten mit q = 0,25–3 %, Stäbe λ = 15–60, Würfel auf Ecke.
- Beim Slicen legt ORSA eine Seitendatei `x.goo.orsa.json` ab (Preset, Parameter, RiskMap, Harz, Drucker).
- Nach dem Druck: Chat-Knöpfe „ok / Stütze abgerissen / Teil abgefallen / Verzug“ + Zone/Höhe. Ablage `~/Library/Application Support/ORSA/calibration/<harz>.toml`.
- Auswertung: je Harz q_min und Spannweite als kleinste fehlerfreie Werte × Sicherheitsfaktor 1,3; RiskThresholds werden je Harzprofil geladen.

## F. UX-Fragen an die UI/UX-Sitzung

1. **Auswahl in 3D:** Klick = eine Stütze, ⇧-Klick = mehrere, Rahmen-Auswahl später? *Vorschlag:* Klick/⇧-Klick + „Alle in Zone wählen“ aus der Karte; Auswahl färbt Spitze + Schaft.
2. **Verschieben:** Kontakt auf der Oberfläche ziehen (Fuß folgt senkrecht) oder Zahlenfelder? *Vorschlag:* Ziehen mit Einrasten auf Fläche, Esc bricht ab; keine Zahlenfelder.
3. **Hinzufügen:** Vorschau-Stütze unter dem Mauszeiger mit Ampelfarbe (lokale Halt-Quote)? *Vorschlag:* ja, Farbe nur Gelb/Rot, sonst neutral.
4. **Gesperrte Stützen:** wie kennzeichnen, und bei „Neu generieren“ behalten? *Vorschlag:* kleiner Punkt am Fuß; behalten als Standard, Rückfrage nur, wenn > 0 gesperrt.
5. **Risiko-Overlay:** automatisch nach Generieren an oder Umschalter? *Vorschlag:* an nach Generieren, Umschalter „Risiken“ in Stützen › Manuell neben „Überhänge“; Grün nie färben.
6. **Halt-Karte:** Top-3 + „Zeigen“ reicht, oder Liste aller Zonen? *Vorschlag:* Top-3 + „Alle (n)“ als aufklappbare Liste; „Zeigen“ fährt Kamera und lässt die Zone 2 s pulsieren.
7. **Presets im Menüband:** Fein/Normal/Schwer als Segmentknopf statt „Stärke“-Combo; Preset-Wechsel generiert sofort neu? *Vorschlag:* Segmentknopf; kein Auto-Neugenerieren, „Generieren“ wird hervorgehoben.
8. **Erweitert-Flyout:** alte Felder (Max Angle, Edge Angle Delta …) ersetzen durch Engine-Parameter (θ_crit/θ_soft, q_min, s0, λ_max)? *Vorschlag:* ja, mit Kurztext je Feld; Hinweis „in Entwicklung“ entfällt.
9. **Claude-Änderungen sichtbar:** Stützen mit Quelle Claude kurz hervorheben, ein Verlaufseintrag „Claude: 6 Stützen ergänzt“ (⌘Z = ein Schritt)? *Vorschlag:* ja, Hervorhebung 3 s, Systemzeile im Chat.
10. **Gleichzeitiges Bearbeiten:** Nutzer editiert, während Claude arbeitet? *Vorschlag:* kein Sperren; Konflikt → Claude übernimmt ORSA-Stand, Systemzeile „Stützen in ORSA geändert – übernommen“.
11. **Freigabe-Aussage:** Tag „Bestanden“ in der Karte vs. Chat-Satz „theoretisch druckbar“ – beides? *Vorschlag:* Karte: Bestanden/Prüfen/Kritisch; Chat nur Satz, nie „druckfertig“.

## G. Umsetzungsplan

| # | Paket | Aufwand | Abhängig | Abnahme |
|---|---|---|---|---|
| 1 | **B-Kern:** lokale Minima, Abwärts-Kanten, Lastnachweis q(z), Mindestanzahl je Insel (Engine) | M | – | Würfel-auf-Ecke-Test grün (≥ 30, q ≥ 1,5 %); bestehende Tests grün |
| 2 | **C-Kern:** `RiskMap` + Werkzeug `support_risks` + Top-3 in Halt-Karte (Text) | M | 1 | 5 Testfälle liefern erwartete Ampel; Karte zeigt Top-3 |
| 3 | **A1:** Datenmodell v2, `print_meshes` mit `face_ranges`, Braces-Platzhalter, serde | S | – | Roundtrip JSON; Mesh identisch zu v1 für v1-Daten |
| 4 | **A2:** ORSA hängt an Engine-Crates; `Supports` = `SupportSet`; Slicen + Projektdatei-Abschnitt | L | 3 | Projekt speichern/laden behält Stützen; ORSA-Slice = Engine-Slice (Pixel-Diff 0) |
| 5 | **A3:** Protokoll `supports`/`get_supports` mit rev; Szene ohne Stützen-Netz | M | 4 | Konflikt-Test (fake GUI); alte GUI-Fallback |
| 6 | **A4:** Bearbeiten in 3D + ⌘Z + gesperrte Stützen | M | 4, UX-Antworten | Verschieben/Löschen/Hinzufügen mit ⌘Z; Claude sieht Änderung beim nächsten Werkzeug |
| 7 | **A5:** Menüband „Generieren“ = Engine, Presets Fein/Normal/Schwer; `tools::supports` ausgeblendet | S | 4 | gleiches Ergebnis Menüband vs. Claude bei gleichem Preset |
| 8 | **B-Ausbau:** variable Dichte (Poisson-Disk auf Fläche), Spitzen/Schaft nach Last, Querstreben, schräge Spitzen | L | 1, 3 | Testfälle B6 vollständig; Verifikation inkl. Streben |
| 9 | **C-Overlay:** Färbung in ORSA, „Zeigen“-Sprung | M | 2, 4 | Overlay ausblendbar, Sprung trifft Zone |
| 10 | **D:** Leitfaden-Updates, Chat-Szenario-Test (`interface/chat.rs`-Tests) | S | 2, 7 | Szenario ≤ 10 Ops, Abschluss „theoretisch druckbar“ |
| 11 | **E:** Kalibrierung | L | 9 | Schwellen je Harz geladen |

Reihenfolge: 1 → 2 sofort (beheben den Praxisfehler, nur Engine), parallel 3; dann 4 → 5 → 6/7; 8, 9, 10; 11 später.

**Risiken**

| Risiko | Gegenmaßnahme |
|---|---|
| Fork-Diff wächst, Upstream-Rebase | Engine-Code nur in eigenen Modulen; `tools::supports` unverändert lassen |
| Versions-Schief App ↔ Engine (Geometrie) | `GEOMETRY_VERSION` im Protokoll; git-rev-Pin; Warnung in Karte |
| Startwerte falsch → trügerisches Grün | Tag „unkalibriert“ in Karte bis E; Ausdruck „theoretisch“ |
| Laufzeit: Verifikation 0,1 mm × mehr Stützen + Lastnachweis | Lastnachweis auf Analyse-Raster (grob), Inselprüfung fein nur einmal am Ende |
| Zu viele Stützen (Narben, Entfernen) | q_min-Obergrenze nicht überschreiten, Presets; Kennzahl „Narbenfläche“ in Karte |
| Claude editiert zu viel | ≤ 10 Ops hart im Werkzeug begrenzen (Fehler mit Hinweis „Parameter ändern“) |
| Projektdatei-Kompatibilität mit Upstream-mslicer | Endabschnitt wird von Upstream ignoriert (wie Sichtflächen) |
