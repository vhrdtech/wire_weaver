---
level: nomicon
---

# Attaching without generated code

`.attachment()` exists only when the device's own [[API crate]] went through `ww_codegen!`, which also generates
`device.port(0)` and every other accessor. Where that code is there, it is the convenient way.

## By global path

`DynClient::global_attachment(gid, trait_name)` gives an [[attachment]] that addresses the trait by its crate's name and
version, not by a path. The device finds the trait wherever it sits in its tree:

```rust
--8<-- "tests/cross_version/src/lib.rs:global_attachment"
```

- It needs no code generated for the device and works whatever the device's API version.
- It is how `ww dfu reboot` reaches the `ww_dfu::BootControl` of any device.
- It can't reach a trait under a [[resource]] array such as `port[]`, since a global path has no index.

[Global paths](addressing_global_full.md) and [Who resolves them](addressing_resolving.md) explain the addressing.

## By absolute path: not yet

Finding a trait's absolute path in the device's [[introspection]] data ([the API model](../nomicon/model_bundle.md)) and
building an [[attachment]] from it would reach arrays too. That is not implemented.
