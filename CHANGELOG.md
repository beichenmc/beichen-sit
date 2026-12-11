# Changelog

## v0.1.2 (2026-12-11)
- Dismount active seats and end active poses when a player switches to spectator mode (`GameModeChange`, dynamically muted when idle).
- Consume paired off-hand `just_clicked` entries immediately instead of waiting for the 5-tick sweep.
- Add `sit.get-up-break`, `sit.get-up-damage`, and `sit.max-distance` configuration options with unit tests.
