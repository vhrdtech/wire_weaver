# Stand-in for ww_indication

`bedrock_led` can use `ww_indication` of ww_stdlib, behind a feature that this firmware leaves off. Cargo resolves the
crate all the same, and with it an older wire_weaver from GitHub. ww_stdlib builds on this repository, so that would be
a circle. The `[patch]` in the firmware's `Cargo.toml` puts this empty crate in its place. It is never compiled.
