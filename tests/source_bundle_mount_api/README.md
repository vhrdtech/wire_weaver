# source_bundle_mount_api

An API root with a `mount!` slot that embeds its bundle with `source_bundle!()` (EVO-93). The slot's fixed level names `ww_api::mount::MountPresence`, whose `FullVersion` comes from `ww_version`, a crate the API itself never names. Its test checks that the embedded bundle has every definition in-line, so a reader decodes it with nothing else at hand.
