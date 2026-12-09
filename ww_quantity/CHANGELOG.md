# Changelog

## Unreleased

### 🚀 Features

- `DynQuantity::scaled` writes a `Fixed` in the largest exact prefix of its unit, `FixedType::scales` and `scaled_example` (INT-19).
- New crate: the dynamic quantities of `wire_weaver_client::quantity` (`DynUnit`, `DynQuantity`, `unit_of`, `parse_quantity_in`, ...), moved here unchanged (CLT-31).
- `parse_point_in` writes a `Point` from text, `25 °C` in its origin or `298.15 K` in its unit, exactly (INT-14).
