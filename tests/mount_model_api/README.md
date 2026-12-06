# mount_model_api

The template of a model built at run time (SRV-92): a root of read-write, read-only and write-only properties, one a `ww_si` fixed-point quantity with a range. `tests/mount_module` decodes its bundle with docs, renames and documents a property anew, and serves the result at a mount slot through `ww_device::mount::ModelModule`.
