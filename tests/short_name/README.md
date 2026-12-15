# short_name

Tests a device's short product name (API-81) through a generated server: its `API_ID`, the USB interface string, ends in `n=pw`, `api_id::parse` and `ApiInfo` read it back, and a client reads it from the device's introspection data.
