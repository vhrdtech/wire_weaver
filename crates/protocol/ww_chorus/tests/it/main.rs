//! The Chorus messages of a legged robot on classic CAN (story 22), byte for byte, and each kind back from its
//! bytes. Every message here fits one 8-byte frame.

mod bit_rate;
mod bulk;
mod discovery;
mod discovery_host;
mod each_size;
mod evolution;
mod passes_on;
mod presence;
mod roles;
mod round_trip;
mod several_buses;
mod story22;
