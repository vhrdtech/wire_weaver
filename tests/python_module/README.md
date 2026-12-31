# python_module

Tests of the Python module, `wire_weaver_py` built from this checkout: arithmetic of `ww.Quantity`, a program reached
over a local socket (the server of `tests/local_socket`, another process), armed levels (`examples/arming_pytest_device.rs`,
another process), APIs mounted in a slot (`mount_pytest_device` of `tests/mount_module`, another process) and an API read as data with `describe()`.
`just test-module-py` builds the module and runs them.
