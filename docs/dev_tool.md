---
level: advanced
---

# Dev GUI tool

`wire_weaver_tool` is an [egui](https://github.com/emilk/egui) app that shows what WireWeaver makes of an API
definition. It shows the parsed AST and the generated code side by side, natively or in the browser through Trunk.

!!! warning "Out of date"
    The tool does not build against the current `wire_weaver_core`, because it uses paths that have moved, such as
    `wire_weaver_core::ast`. It lives outside the repository's Cargo workspace, so CI does not build it either. Its
    status and plans are TOOL-6 in the
    [feature tracker](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md).

Other tools do the same jobs today:

- `ww api tree <path>` and `ww api ast <path>` print the [[resource]] tree and the parsed bundle of an [[API crate]],
  as [`ww api`](reference/cli/api.md) describes.
- `debug_to_file = "../../target/some_name.rs"` in a `ww_codegen!` or `ww_impl!` call writes the generated code to a
  file.
- `ww introspect` and the [Python module](python.md) show the API of a connected device and call it.

## What it shows

- It loads and parses a source file with type and API definitions, and reloads or parses it again when asked.
- It shows the internal AST, and the parser's warnings and errors.
- It shows the generated [[serdes]] code of each struct, enum and `const`.
- It shows the generated [[server]] [[dispatcher]] and the [[client]] code.
- A `no_alloc` switch compares the code for embedded targets with the code for hosts.

## Planned

- Input and output widgets for the types, such as numbers with SI units as a spinner, a dial or a slider, and strings
  and colors.
- A UI like the documentation of an API, which calls a live [[server]].
- A mock server UI, which answers with user input, recorded answers or examples.
- Types and APIs loaded from bytecode, and sources compiled to bytecode, through a Rust FFI or a service on the PC.
