# ww_sketch

> Prototypes in a few lines: cells, methods and plots of a sketch, served beside its blocking loop

A sketch registers `static` cells and functions, starts, and runs its own loop with blocking delays. The delays, or a
periodic interrupt, serve clients meanwhile, and the methods they call run in the loop. It is a thin layer over
[`ww_registry`](../ww_registry/README.md).

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for a guide.
