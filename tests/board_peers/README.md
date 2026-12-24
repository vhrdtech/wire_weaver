# board_peers

Tests `client = "embedded", use_async = true` (CLT-14), the async client of firmware, and the peers of a server.

- On a simulated line with a clock of its own, where a task is polled only when it was woken: calls, a call dropped or
  leaked at each await point, full slots, timeouts, late answers, lost links, a loop that is stuck.
- On a simulated CAN bus: two boards that serve and call each other at once, and a method that calls back before it
  answers.
