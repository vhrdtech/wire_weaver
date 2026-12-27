//! The build script knows `Reading` with the features `wide` and `float`, the firmware without them (SRV-121).
use wire_weaver::Encoded;
use wire_weaver::shrink_wrap::wire_hash::WireHash;

/// As the build script writes it: the bytes, and the wire hash of the type there.
const BUILT: u64 = match <cfg_variants_api::Reading as WireHash>::WIRE_HASH {
    Some(hash) => hash,
    None => panic!("no hash"),
};
const READING: Encoded<cfg_variants_narrow_api::Reading> = Encoded::from_build_script(&[0, 7], BUILT);

fn main() {
    _ = READING;
}
