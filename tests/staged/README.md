# staged

Staged properties and timed requests (API-66), end to end: a blocking server as a firmware has it and an async one on
a host, driven through `ww_device` and the real host event loop (`tests_common`). It covers commits of the whole API
and of one level, a handler's error at a commit, requests that wait for the shared clock or are refused without it, a
full queue, the dynamic client, and a timed commit through a hub.
