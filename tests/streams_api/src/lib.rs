//! Test API of `tests/streams`: plain streams and sinks, user-defined item types, an array of streams, and
//! sideband values, for the basic stream and sink dispatch tests.
use ww_api::prelude::*;

#[ww_api_root]
#[effect(edit)]
trait Streams {
    stream!(plain_stream: u8);
    sink!(plain_sink: u8);
    stream!(vec_stream: [u8]);
    stream!(array_of_streams[]: [u8]);
    fn finish();
    stream!(user_stream: Point);
    sink!(user_sink: Point);
    sink!(bytes_sink: [u8]);
    /// Handler sends `count` user_stream updates and one array_of_streams[1] update, returns how many user_stream
    /// updates were sent before running out of space
    fn emit(count: u8) -> u8;
    /// Handler sends `StreamSideband::User(user)` to user_sink
    fn sink_sideband(user: u32);
    /// Items that end mid-byte and carry a size of their own
    stream!(odd_stream: Odd<'i>);
    /// A built-in type that is not a number: one `char` per item
    stream!(char_stream: char);
}

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Point {
    pub x: i16,
    pub y: i16,
}

/// Ends on a bit (`flag`) and has a size of its own (`name`), so it doesn't fill whole bytes of an event in place.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone))]
pub struct Odd<'i> {
    pub n: u8,
    pub name: &'i str,
    pub flag: bool,
}

/// `#[ww_trait]` makes a Rust trait for rustdoc (`ww_api::api_doc`), this fails to compile if its shape changes.
#[cfg(test)]
#[allow(dead_code, reason = "exists for the rendered documentation only")]
fn doc_trait<T: Streams>() {
    use ww_api::api_doc::{Sink, Stream};
    let _: fn() -> Stream<u8> = T::plain_stream;
    let _: fn() -> Sink<u8> = T::plain_sink;
    let _: fn() -> Stream<[u8]> = T::vec_stream;
    let _: fn(UNib32) -> Stream<[u8]> = T::array_of_streams;
    let _: fn() = T::finish;
    let _: fn(u8) -> u8 = T::emit;
    let _: fn() -> Stream<Odd<'static>> = T::odd_stream;
}
