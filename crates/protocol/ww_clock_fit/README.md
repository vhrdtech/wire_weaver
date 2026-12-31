# ww_clock_fit

> Fits one clock against another from timestamp pairs, in integers without alloc

`Estimator` keeps a sliding window of samples (shared time, device time) and fits a line through the best of them: how
fast the device's clock runs, and the shared time at any local one. A host samples with round trips, a node of a CAN
bus with one-way pairs of hardware timestamps. It is `no_std`, has no dependencies and uses 64-bit integers only, so
it runs on a Cortex-M0+ as well as on a PC.

`wire_weaver_client`'s clock sync and `ww_chorus`'s bus time are built on it. See the
[main repo](https://github.com/vhrdtech/wire_weaver) for the full picture.
