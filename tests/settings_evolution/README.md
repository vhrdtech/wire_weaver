# settings_evolution

Tests the evolution checker on settings groups (EVO-87, `docs/evolution/rules_settings.md`). Each crate in `fixtures/` is `settings_evolution_api` 0.2.0 with its group changed in one way: compatible changes, a removed slot not retired, a retired slot used again, a retired slot un-retired, a slot's type changed. `tests/it` runs `ww api check --against` the released 0.1.0 snapshot on each and checks the verdict; the compatible and the removed slot transcripts are the book's, in `docs/generated/settings/`.

The fixtures are outside the workspace (`exclude` in the root `Cargo.toml`): they share the name of `tests/settings_evolution_api`.
