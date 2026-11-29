# media_hub_api

The API of the media box example's home hub: a lamp that toggles, with an observed `on` and a brightness. The hub
(`media_box::hub`) serves it in a process of its own, and the media box (`media_box_api`) mounts it at its `hub`
slot. See `examples/media_box` and the book's chapter Mounts.
