---
level: nomicon
---

# Small messages in one frame

Messages are appended to a frame back to back, each with its own head. Nothing is padded between them and nothing
separates them: the receiver reads a head, learns the length, skips the payload and reads the next head.

Three messages of 4, 5 and 2 bytes, with user kinds 0, 1 and 2, written into a 16 byte frame:

```rust
--8<-- "examples/link_tour/src/wire.rs:small_frame"
```

`flush` returns 14: the frame uses 14 of its 16 bytes.

```bits
--8<-- "docs/generated/framer_wire/small.txt"
```

The fence shows the three heads one after another, `04`, `15` and `22`, each followed by its payload. A `Full`
message is returned from the receiver's staged frame in place, with no copy.
