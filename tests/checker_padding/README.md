# checker_padding

A struct before and after a field is added into its padding bits, and the bytes both versions write and read.
It is the example of the book page "Fields in padding bits" (`docs/nomicon/checker_padding.md`), and a test writes the bytes into `docs/generated/checker/`.
It may depend on `ww_api` only. Run it with `cargo nextest run -p checker_padding`.
