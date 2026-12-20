# staged_api

API of the staged property tests (API-66), shaped like a power stage: a voltage and a limit that apply together, a
gate delay per leg, and legs whose duty cycle and state are staged, next to a ramp and a fan written at once.

Used by `tests/staged` and by the `qemu-staged` firmware bench, never built on its own.
