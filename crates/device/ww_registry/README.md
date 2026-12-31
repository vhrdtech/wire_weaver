# ww_registry

> A device API built at start with a few calls: no trait, no macro, no heap

A firmware registers `static` cells as properties and functions as methods, then serves the result as the whole
device or in a mount slot. Clients see an ordinary API with units, ranges and docs. For prototypes, for firmware whose
parts are known only at start, and for languages without the macros.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for a guide.
