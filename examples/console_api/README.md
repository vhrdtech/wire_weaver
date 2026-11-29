# console_api

> API of the console example: a shell's text output sent as a counted stream, compressed by the device

A device whose shell writes text, the way a UART carries a shell or a TUI to a host. The `output` stream is a counted stream of byte chunks; the API doesn't say whether it is compressed: the device decides by the state it keeps for the stream, and the host asks for it raw when it wants. `run` makes the shell print the output of a command, `chunk` sets how many bytes one event carries.

The device and its host side are in `examples/console`; the book's chapter "Stream compression" walks through both.
