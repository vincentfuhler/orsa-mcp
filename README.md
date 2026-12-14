# ORSA – Open Resin Slicing Assistant (MCP-Server)

MCP-Server `orsa` (Binary `orsa-mcp`) für ORSA. ORSA basiert auf
[mslicer](https://github.com/connorslade/mslicer) von Connor Slade (GPL-3.0) und ist nicht mit Anthropic verbunden.
Resin-(MSLA-)Slicer-Workflow:
deterministische Analyse, Orientierung und Stützen; Claude (Claude Code + lokaler MCP-Server) als Pilot.
Zieldrucker: Elegoo Saturn 4 Ultra 16K (.goo).

- Architektur: [ARCHITECTURE.md](ARCHITECTURE.md)
- Rolle von Claude, Schwellen: [CLAUDE.md](CLAUDE.md)
- Setup auf dem Mac: [docs/local-setup.md](docs/local-setup.md)

```bash
cargo test --workspace && cargo build -r -p mslicer-mcp   # → target/release/orsa-mcp
```

Status: v0 – Punktstützen, keine Baumstützen/Querstreben, Belichtungswerte unkalibriert.

Lizenz: GPL-3.0-only, siehe [LICENSE](LICENSE).
