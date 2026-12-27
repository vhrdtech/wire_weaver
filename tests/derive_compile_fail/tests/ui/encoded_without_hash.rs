//! A type with a hand-written encoder has no wire hash until its crate implements it (SRV-121).
use wire_weaver::Encoded;
use wire_weaver::shrink_wrap::{BufWriter, ElementSize, Error, SerializeShrinkWrap};

struct ByHand;

impl SerializeShrinkWrap for ByHand {
    const ELEMENT_SIZE: ElementSize = ElementSize::SelfDescribing;

    fn ser_shrink_wrap(&self, _: &mut BufWriter) -> Result<(), Error> {
        Ok(())
    }
}

const ANSWER: Encoded<ByHand> = Encoded::from_build_script(&[], 0);

fn main() {
    _ = ANSWER;
}
