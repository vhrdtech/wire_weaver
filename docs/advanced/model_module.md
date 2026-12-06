---
level: advanced
---

# A model built at run time

A host program sometimes learns an API only when it runs. A simulator loads a plugin, a C library with a table of settings: a name, a range, a doc and a value each. No API trait describes the table, so no code is generated for it. The program still wants clients to see the settings as properties, with names, docs and units, like any other API.

`ModelModule` serves such an API at a [[mount slot]]. The program builds the API's model, a `ww_self::ApiBundleOwned`, at run time. A `PropertyTable` holds the values. `ModelModule` is a [[mount module]], so a `ModuleSlot` serves it as it serves a linked [[server]] ([A module slot](module_slot.md)). It is a host feature: it allocates, and comes with the `model` feature of `ww_device`.

The page uses the test crate `tests/mount_module`. The TV of `mounts_api` serves its `hub` slot from a `ModelModule`, and the model starts from a template in `tests/mount_model_api`.

## Building the model

A model built from scratch is long, since every type needs its definition. A template is shorter: an [[API crate]] whose root holds properties of the types the program needs. `ww_codegen!` with `bundle = "with_docs"` puts the template's model into a [[constant]], with every dependency type in line ([The model in a program](../api/json.md#the-model-in-a-program)). This template has a fixed-point duty cycle with a range, a run time in milliseconds and a trigger:

```rust
--8<-- "tests/mount_model_api/src/lib.rs:root"
```

The program decodes the template and changes what the plugin says. Here it renames `duty` and gives it a doc of its own. The ids stay as the template has them, and the table answers by id:

```rust
--8<-- "tests/mount_module/src/tests/model.rs:built"
```

`ModelModule::new` checks the model once. The root may hold properties only: `const`, `ro`, `rw` and `wo`, each flat and not [[observed]]. A method, a [[stream]], a nested trait, an [[array]] or a slot is refused with a `ModelError` that names the item.

## The table

A `PropertyTable` reads and writes each property as the shrink_wrap bytes of its type. The module routes a [[request]] by the property's id, checks its access, and hands the table only what the property allows. The test's table keeps its values behind a mutex the test shares:

```rust
--8<-- "tests/mount_module/src/modules.rs:table"
```

A refusal reaches the [[client]] as the error a generated server sends:

| `PropertyRefusal` | The client's error | Use it for |
|---|---|---|
| `Common(e)` | `Common(e)` | `Busy`, `Refused`, `InvalidArgument` and the other common errors |
| `Undecodable` | `PropertyDesFailed` | written bytes that are no value of the property's type |
| `Unimplemented` | `Unimplemented` | a property with no value behind it |

The module answers the rest the way a generated server does. An id the model doesn't have is `BadPath`. A write to a read-only property, a read of a write-only one and a call are `OperationNotSupported`.

## What a client sees

The slot's `presence` names the template's crate and the hash of the model without docs. A client compares that hash with what it knows, finds it new, and asks the slot for the model with docs. It then knows `duty_limit` by its new name and doc, and a dynamic client reads and writes it like any property. A program that changes the model loads a new `ModelModule`; the new hash makes clients learn the slot again.

The model with docs goes out in chunks of 128 bytes. The module sends as many as fit the slot's `OUT` buffer, and the rest at the slot's next polls. `OUT` therefore needs room for one chunk only, 160 bytes with its [[event]].

A [[request]] without a seq is served without an answer: a write is still written. `Introspect` is the exception, since a client sends it without a seq.
