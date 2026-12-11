# common_detail_api

A device's common-error detail type (API-80): the root declares `#[ww_api_root(detail = Holder)]`, and a mounted stand-in for a standard library trait refuses with `InUse { by: Typed(Holder::Leds) }`. The stand-in keeps this test free of a `ww_stdlib` dependency.
