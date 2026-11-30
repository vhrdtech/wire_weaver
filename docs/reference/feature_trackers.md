---
level: basic
---

# Feature trackers

Each repository keeps one file, `FEATURES.md`, that says what works, what is being built and what is planned. It is
the only place where that status is kept, so this book links the files instead of copying them. The book describes
how things work; a tracker says whether they work yet.

| Repository | Its tracker covers |
|---|---|
| [wire_weaver](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md) | The framework: API traits and generated code, the server and client runtimes, transports, the hub, evolution, tools and the book. |
| [shrink_wrap](https://github.com/romixlab/shrink_wrap/blob/main/FEATURES.md) | The wire format and its derive macro. |
| [ww_base](https://github.com/vhrdtech/ww_base/blob/main/FEATURES.md) | The base crates: units and numbers, dates, versions, common errors, checksums and the global type ids. |
| [ww_stdlib](https://github.com/vhrdtech/ww_stdlib/blob/main/FEATURES.md) | The standard library: its API crates, their helpers and the `ww` commands for them. |
| [ww_tape](https://github.com/vhrdtech/ww_tape/blob/main/FEATURES.md) | The tape format, its writers and readers. |

## Reading an item

An item has a status mark, an identifier such as `SRV-4` and a title. The top of each file explains the marks. Most
items also name their planned release, and a done item links the documentation, crate or test that shows the feature.

The identifier is stable: a tracker never renumbers an item or reuses an identifier. Commit messages, changelog
entries and `TODO` comments in the source therefore refer to it.

An identifier belongs to one repository. Items of the [[standard library]], the base crates and the [[wire format]]
moved out of the WireWeaver tracker with their identifiers. An identifier that one file does not list is therefore in
another file.
