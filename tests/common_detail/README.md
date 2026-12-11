# common_detail

Tests typed common-error details (API-80): the device of `common_detail_api` refuses calls of its mounted stand-in trait with `InUse { by: Typed(Holder::Leds) }`. The generated client decodes the detail with `typed::<Holder>()`, and `Display` prints the variant's doc line, "In use by the LEDs".

The same server also backs `inproc:detail-device` of `tests/hub_pytest_device`, for `wire_weaver_py`'s Python `RemoteError` tests in ww_tools.
