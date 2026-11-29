# link_tour

The link layer and the framer by hand, on one PC and with no device: link messages packed into 64 byte USB packets and read back, the frozen hello of each medium, a generation mismatch, and the frame prefix of UDP finding a lost and a repeated datagram.

```sh
cargo run -p link_tour --example link_tour
```

The book's chapters on the link layer and the framer use it, and `tests/it/book.rs` writes what they show into `docs/generated/link_tour/`.
