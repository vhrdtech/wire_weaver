# ww_settings_derive changelog

## Unreleased

### 📚 Documentation

- A README.

### ⚠️ Breaking

- `#[derive(Settings)]` reads the crate's `[package.metadata.wire_weaver] wire` into `SettingsGroup::WIRE`; an unreadable line fails to compile (EVO-99).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.

### 🚀 Features

- First version (STD-32): `#[derive(Settings)]` for `ww_settings` groups, compile errors for a missing
  `#[setting(..)]`, a slot above 255, a slot used twice or a retired slot used again.
