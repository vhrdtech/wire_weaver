# settings_evolution_api

A settings group (`#[derive(ww_settings::Settings)]`) on `w1.0`, as released, with its snapshot in `api_snapshots/`. `tests/settings_evolution` checks later versions of it against that snapshot, one per rule of stored settings (EVO-87, `docs/evolution/rules_settings.md`).

`WW_API_SAVE=1 cargo test -p settings_evolution_api --test evolution` saves the snapshot again after a change.
