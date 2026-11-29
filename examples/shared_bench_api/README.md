# shared_bench_api

API of the shared bench example device: a test fixture on a lab bench with two CAN buses, each claimable through the
ww hub, and a stream of the supply voltage of the board under test. Several programs use it at once through the
hub: a bit rate sweep, a Python monitor and a viewer.

It is wire line 1 at w1.0 (book example A10).
