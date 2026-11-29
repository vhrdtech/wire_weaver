# media_box_api

The API of the media box example: a TV box with its own volume and input. It has a `hub` slot that mounts
`media_hub_api`, and an `apps` array of slots keyed by name. What a slot holds is served by another process; the box forwards to it.
See `examples/media_box` and the book's chapter Mounts.
