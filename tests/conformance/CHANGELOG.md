# conformance changelog

## Unreleased

### Features

- Cases for requests into mount slots, their refusal, and a presence with a load counter (SRV-129, EVO-117).
- Cases for commits that name the load of their mount slot, one and two slots deep (SRV-129).
- Cases `array_vec.*` and `struct.owned_bounded`: `ArrayVec` of a number and a struct, over the bound rejected (EVO-103).
- Cases `enum_set.*`: empty, some and all variants, and bit 31 (INT-27).
- Cases `char.*`: ASCII to U+10FFFF, and surrogates and 0x110000 rejected (INT-26).
- The conformance matrix page explains its marks in a table.
