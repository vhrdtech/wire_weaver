# Changelog

## Unreleased

### Features

- `FixedType::writes_exponent`: whether a ratio is written as `35e-1`, its prefix having no symbol (INT-14).
- The words of a ratio (`%`, `ppm`, `[ppm]`, ...) are read by the `Registry` of `exact_units` 0.3.4 (INT-21).
- `DynQuantity` calculates and compares with its unit: `checked_add`, `checked_mul`, `checked_cmp` and more (TOOL-46).
- `Plain`, `DynQuantity::to_plain` and `from_plain`: a quantity as numbers and names, for another copy of the crate (TOOL-48).
- `expr`: values as Rust expressions with quantities, `parse_value` and `to_expr` (`q!(120 Ω)`), moved from `wire_weaver_client` (CLT-103).
- `expr::to_expr_with`: `to_expr` with a hook for values a tool writes its own way (CBUS-8).

### Fixes

- `expr` reads a `Point` from `"25 °C"` or `q!("25 °C")` and prints it so; strings work for every quantity (CLT-134).
- Text writes a whole number in the narrowest type that holds it (`whole_number`), not `i32`; `float_number` (INT-30).
- `DynQuantity` shows a unit refusing its prefix as `Fixed` does: `90 °`, not `9000 c°` (CLT-54).
- `parse_quantity` without a unit reads `5`, `5 %` or `3 ppm` as a ratio, the form a ratio is written in (INT-21).
- `DynUnit::named_symbol` and `count_of`: whether a count's `Of` has a unit worth writing (`None` for
  `DynUnit::Unknown` and a ratio's empty symbol), for `ww_json`'s count round trip under strict units
  (P2401#14dec-2328).

### Features

- `parse_quantity_in` reads another unit of the quantity (`1 d` for hours); writes convert exactly; `same_quantity` (INT-29).
- `DynQuantity::scaled` writes a `Fixed` in the largest exact prefix of its unit, `FixedType::scales` and `scaled_example` (INT-19).
- New crate: the dynamic quantities of `wire_weaver_client::quantity` (`DynUnit`, `DynQuantity`, `unit_of`, `parse_quantity_in`, ...), moved here unchanged (CLT-31).
- `parse_point_in` writes a `Point` from text, `25 °C` in its origin or `298.15 K` in its unit, exactly (INT-14).

### Fixes

- `parse_quantity_in` reads integers past `i64` exactly: `"18446744073709551615 µs"` reads back into a `u64` field.
