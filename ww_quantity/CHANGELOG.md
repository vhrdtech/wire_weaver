# Changelog

## Unreleased

### Fixes

- `DynQuantity` shows a unit refusing its prefix as `Fixed` does: `90 °`, not `9000 c°` (CLT-54).
- `parse_quantity` without a unit reads `5`, `5 %` or `3 ppm` as a ratio, the form a ratio is written in (INT-21).

### Features

- `parse_quantity_in` reads another unit of the quantity (`1 d` for hours); writes convert exactly; `same_quantity` (INT-29).
- `DynQuantity::scaled` writes a `Fixed` in the largest exact prefix of its unit, `FixedType::scales` and `scaled_example` (INT-19).
- New crate: the dynamic quantities of `wire_weaver_client::quantity` (`DynUnit`, `DynQuantity`, `unit_of`, `parse_quantity_in`, ...), moved here unchanged (CLT-31).
- `parse_point_in` writes a `Point` from text, `25 °C` in its origin or `298.15 K` in its unit, exactly (INT-14).

### Fixes

- `parse_quantity_in` reads integers past `i64` exactly: `"18446744073709551615 µs"` reads back into a `u64` field.
