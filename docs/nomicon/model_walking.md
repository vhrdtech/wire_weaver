---
level: nomicon
---

# Walking the model

The model is data, so tools read it. With the `std` feature, `ww_self` gives each type an [[owned]] form
(`TypeOwned`, `ValueOwned`, `ApiBundleOwned`, ...) and [[methods]] that walk it without generated code. A visitor
trait goes over every node when a method of that kind is not enough.

## Helpers on the owned types

| Helper | Does |
|---|---|
| `ApiBundleOwned::get_item(id_chain)` | Finds the item a request's path reaches. |
| `get_trait`, `get_ty`, `crate_name`, `crate_version` | Resolve a nested trait, an out-of-line type, or an `ext_crates` entry by its index. |
| `TypeOwned::get_in_line(bundle)` | Follows an `OutOfLine` reference to the type itself. |
| `TypeOwned::human_name`, `human_definition` | A Rust-like name such as `Option<Vec<u8>>`, or the full definition, with or without the crate's name, for display. |
| `is_lifetime`, `is_unsized`, `is_byte_slice`, `max_len` | What a type needs structurally: whether it borrows, whether its size is written to the FIFO, whether it is a byte vector, what bound a `MaxLen` carries. |
| `ValueOwned::doc_message` | Turns the first doc line of an error variant into a message with its fields filled in. This is what generated error types print. |
| `ApiItemKindOwned::as_stream_fn`, `as_stream` | See every device-to-host stream, in any of its three forms, as one shape: item type, delivery, arguments, return type. |

The type name of the thermometer's `gain` in [the first page](model_bundle.md) comes from `human_name`.

## Error lists

`ww_self::errors` reads the per-[[method]] `#[errors(..)]` lists: `error_list`, `error_list_docs` (one doc line per entry),
`error_list_contains` (whether a returned error value matches the list) and `error_list_allows_common`. A
[[common error]] is not a type of the model: tools read it from the protocol's error [[event]].

## Visitors

`ww_self::visit::Visit` (read-only) and `ww_self::visit_mut::VisitMut` (mutable) are visitor traits over every node
kind of the model. One `define_visitor!` macro generates both. Each has a method per node (`visit_type`,
`visit_api_item_kind`, ...) that by default visits the node's children, and leaf [[methods]] (`visit_ident`,
`visit_docs`) that do nothing.

Override the nodes you care about and call the matching free function, such as `visit::visit_api_bundle`, to keep
descending. The signature computation (`Canonical`) and the remapping pass of `inline` both work this way. They override a
few methods to rewrite the index fields that need renumbering: `type_idx`, `trait_idx` and `crate_idx`.

## Who uses the model

| Crate | Uses it for |
|---|---|
| `wire_weaver_core` | Builds an `ApiBundle` from the trait source it parses, and gives it to the server codegen (the introspection data a device can send) and the client codegen. |
| `wire_weaver_client` | The dynamic client, compatibility checks against a cached bundle, and the layout of the generated client. |
| `wire_weaver_cli`, `wire_weaver_py` | Print an API tree, introspect a live device, and expose the API to Python. |
| `ww_snapshots` | Finds the saved bundle of a crate version, so a device can skip its definitions and a host can still resolve and check them. |
