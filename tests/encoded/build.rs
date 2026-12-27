//! Encodes the answers of the servers in `src/lib.rs`.

// --8<-- [start:build]
#[path = "src/values.rs"]
mod values;

use encoded_api::{Capabilities, ChannelCapability, Rating};
use wire_weaver_core::answers::AnswersError;
use wire_weaver_core::encode_answers;

fn main() -> Result<(), AnswersError> {
    encode_answers!("answers.rs";
        CAPABILITIES: Capabilities<'static> = values::CAPABILITIES;
        CHANNELS: [ChannelCapability<'static>] = values::CHANNELS.iter().cloned();
        RATING: Rating = values::RATING;
        NAME: &'static str = values::NAME;
    )
}
// --8<-- [end:build]
