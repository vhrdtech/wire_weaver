# chorus

Tests of a Chorus node (CBUS-3): the table `ww_codegen!(.., chorus = ..)` generates from a bus API, `ww_chorus::Node`
which serves the bus's requests with the handlers of the point-to-point API, and twelve such nodes on `ww_can_sim`.
