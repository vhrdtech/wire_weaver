//! Events written in place, for servers.
//!
//! The writers below each write one kind of [Event] with [EventBuilder] and [EventKindBuilder], the same bytes as
//! serializing the [Event], without linking [Event]'s serializer. That one covers every [EventKind], so a firmware
//! that calls it also gets the `Series<Second>` codec of [EventKind::PropertyUpdate] and the [StreamHead] writer of
//! [EventKind::StreamItem], whether it observes and streams or not (SRV-54, about 2 KB on a Cortex-M0+). Server
//! code (generated or in `ww_device`) uses only these. [ser_ok_event] takes any [EventKind] and so does link it: it
//! is for hosts and tests.
//!
//! [StreamHead]: crate::stream::StreamHead

use super::{Event, EventKind, EventKindDiscriminants, ResourceIndex, StreamSideband};
use crate::builder::{EventBuilder, EventKindBuilder};
use wire_weaver::shrink_wrap::{
    BufReader, BufWriter, Error, SerializeShrinkWrap, UVlq32, ref_vec::RefVec,
    tail_bytes::TailBytes,
};
use ww_si::Millis;

/// Serialize an `Ok` event of any kind. Links the serializer of every [EventKind], see the [module docs](self):
/// device code uses the writer of its kind instead.
pub fn ser_ok_event<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    kind: EventKind<'_>,
) -> Result<&'a [u8], Error> {
    let mut wr = BufWriter::new(scratch);
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(kind),
    };
    event.ser_shrink_wrap(&mut wr)?;
    wr.finish_and_take()
}

/// What an event says as the reply of a request, from [read_reply].
#[derive(Debug)]
pub enum Reply<'i> {
    /// It ran: the serialized [EventKind::Value], empty for [EventKind::Written].
    Ran(&'i [u8]),
    /// It failed.
    Failed(ErrorBytes<'i>),
    /// Not the reply of a call, read, write or commit: a stream's item, an update, [EventKind::Queued].
    Other,
}

/// An [Error](super::Error) with its kind as bytes: passed on, a newer kind included, without linking the codec of
/// every [ErrorKind](super::ErrorKind).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorBytes<'i> {
    /// Which site raised it, see [err_seq](crate::err_seq).
    pub err_seq: u32,
    /// The serialized [ErrorKind](super::ErrorKind): for one without fields its discriminant alone.
    pub kind: &'i [u8],
}

impl<'i> ErrorBytes<'i> {
    /// Read what a serialized [Error](super::Error) holds.
    ///
    /// # Errors
    ///
    /// When it is cut short.
    pub fn read(rd: &mut BufReader<'i>) -> Result<Self, Error> {
        let err_seq = rd.read_unib32()?;
        let len = rd.read_rev_len()?;
        let kind = rd.read_raw_slice(len)?;
        Ok(ErrorBytes { err_seq, kind })
    }

    /// Write the bytes of the [Error](super::Error).
    ///
    /// # Errors
    ///
    /// When they don't fit.
    pub fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        wr.write_unib32(self.err_seq)?;
        wr.write_raw_slice(self.kind)?;
        wr.write_rev_len(self.kind.len())?;
        Ok(())
    }
}

/// The seq of an event and what it says as a reply, without linking the decoder of every [EventKind].
///
/// # Errors
///
/// When `event` isn't an [Event].
pub fn read_reply(event: &[u8]) -> Result<(u32, Reply<'_>), Error> {
    let mut rd = BufReader::new(event);
    let seq = rd.read_uvlq32()?;
    if !rd.read_bool()? {
        return Ok((seq, Reply::Failed(ErrorBytes::read(&mut rd)?)));
    }
    let kind = rd.read_nib_value()?;
    let reply = if kind == EventKindDiscriminants::Value.discriminant() {
        Reply::Ran(rd.read::<TailBytes<'_>>()?.0)
    } else if kind == EventKindDiscriminants::Written.discriminant() {
        Reply::Ran(&[])
    } else {
        Reply::Other
    };
    Ok((seq, reply))
}

/// The seq and the wait of an [EventKind::Queued] event, `None` for any other. Apart from [read_reply], which says
/// [Other](Reply::Other) for it, so that only a client which waits for such a request links this.
pub fn read_queued(event: &[u8]) -> Option<(u32, Millis<u32>)> {
    let mut rd = BufReader::new(event);
    let seq = rd.read_uvlq32().ok()?;
    let is_queued = rd.read_bool().ok()?
        && rd.read_nib_value().ok()? == EventKindDiscriminants::Queued.discriminant();
    if !is_queued {
        return None;
    }
    let wait = rd.read_uvlq32().ok()?;
    Some((seq, Millis::new(wait)))
}

/// What a [Routed] event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutedKind {
    /// [EventKind::StreamData], followed by the data.
    Data,
    /// [EventKind::StreamSideband], followed by the [StreamSideband].
    Sideband,
    /// [EventKind::StreamItem], followed by its [StreamHead](crate::stream::StreamHead) and the data.
    #[cfg(feature = "streams")]
    Item,
    /// [EventKind::PropertyUpdate], followed by its times, what was missed, and the values.
    Update,
}

/// An event that answers no request, read as far as where it belongs: of a stream, a sink or an observed level.
///
/// The rest is read by whoever it belongs to: a client links only the kinds it takes.
#[derive(Clone)]
pub struct Routed<'i> {
    /// Which kind of event.
    pub kind: RoutedKind,
    /// Of the stream or the sink, or of the trait level.
    pub path: RefVec<'i, ResourceIndex>,
    /// At the fields after the path.
    pub rest: BufReader<'i>,
}

/// Where `event` belongs, `None` when it answers a request, is of a kind this build doesn't know, or is malformed.
#[inline(never)]
pub fn read_routed(event: &[u8]) -> Option<Routed<'_>> {
    let mut rest = BufReader::new(event);
    rest.read_uvlq32().ok()?;
    if !rest.read_bool().ok()? {
        return None;
    }
    let number = rest.read_nib_value().ok()?;
    let kinds = [
        (EventKindDiscriminants::StreamData, RoutedKind::Data),
        (EventKindDiscriminants::StreamSideband, RoutedKind::Sideband),
        #[cfg(feature = "streams")]
        (EventKindDiscriminants::StreamItem, RoutedKind::Item),
        (EventKindDiscriminants::PropertyUpdate, RoutedKind::Update),
    ];
    let mut kinds = kinds.into_iter();
    let (_, kind) = kinds.find(|(of_wire, _)| of_wire.discriminant() == number)?;
    let path = rest.read().ok()?;
    Some(Routed { kind, path, rest })
}

/// Serialize an event carrying `error`.
pub fn ser_err_event<'i>(
    scratch: &'i mut [u8],
    seq: u32,
    error: super::Error<'_>,
) -> Result<&'i [u8], Error> {
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    error.ser_shrink_wrap(&mut wr)?;
    event_builder.finish(false, &mut wr);
    wr.finish_and_take()
}

/// Serialize the [EventKind::Value] of a method that returns nothing, nothing at all when `seq` is 0.
pub fn ser_unit_return_event(scratch: &mut [u8], seq: u32) -> Result<&[u8], Error> {
    if seq == 0 {
        return Ok(&[]);
    }
    ser_value_event(scratch, seq, &[])
}

/// Serialize an [EventKind::Written], nothing at all when `seq` is 0.
pub fn ser_written_event(scratch: &mut [u8], seq: u32) -> Result<&[u8], Error> {
    if seq == 0 {
        return Ok(&[]);
    }
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    kind_builder.finish_with_kind(EventKindDiscriminants::Written, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

/// Serialize an [EventKind::Value] with `data`, a value serialized before (with `to_ww_bytes`).
pub fn ser_value_event<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    data: &[u8],
) -> Result<&'a [u8], Error> {
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    wr.write_raw_slice(data)?;
    kind_builder.finish_with_kind(EventKindDiscriminants::Value, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

/// Serialize an [EventKind::StreamData] of the stream at `path` with `data` as it is: a chunk of a byte stream,
/// or a value serialized before. [ser_stream_data_event](crate::stream::ser_stream_data_event) serializes the value
/// in place instead.
pub fn ser_stream_data_bytes_event<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    path: &[ResourceIndex],
    data: &[u8],
) -> Result<&'a [u8], Error> {
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    wr.write(&RefVec::Slice { slice: path })?;
    wr.write_raw_slice(data)?;
    kind_builder.finish_with_kind(EventKindDiscriminants::StreamData, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

/// Serialize an [EventKind::StreamSideband] of the stream (or sink) at `path`.
pub fn ser_stream_sideband_event<'a>(
    scratch: &'a mut [u8],
    seq: u32,
    path: &[ResourceIndex],
    sideband: StreamSideband,
) -> Result<&'a [u8], Error> {
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    wr.write(&RefVec::Slice { slice: path })?;
    wr.write(&sideband)?;
    kind_builder.finish_with_kind(EventKindDiscriminants::StreamSideband, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error as WwError, ErrorKind};
    use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, UNib32, UVlq64};

    fn whole<'a, 'i>(
        buf: &'a mut [u8],
        seq: u32,
        result: Result<EventKind<'i>, WwError<'i>>,
    ) -> &'a [u8] {
        Event {
            seq: UVlq32(seq),
            result,
        }
        .to_ww_bytes(buf)
        .unwrap()
    }

    const SEQS: [u32; 4] = [0, 1, 127, 0x1234_5678];
    const DATA: [&[u8]; 3] = [
        &[],
        &[0xaa],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17],
    ];
    #[test]
    fn read_routed_finds_where_an_event_belongs() {
        let path = crate::resource_path([2, 300]);
        let refs = || RefVec::Slice { slice: &path };
        let is_here = |found: &Routed<'_>| found.path.iter().map(Result::unwrap).eq(path);
        let mut buf = [0; 128];
        for data in DATA {
            let kind = EventKind::StreamData {
                path: refs(),
                data: TailBytes(data),
            };
            let mut found = read_routed(whole(&mut buf, 0, Ok(kind))).unwrap();
            assert_eq!(found.kind, RoutedKind::Data);
            assert!(is_here(&found), "the path is the event's");
            assert_eq!(found.rest.read::<TailBytes<'_>>().unwrap().0, data);

            #[cfg(feature = "streams")]
            {
                let head = crate::stream::StreamHead::at(77_000);
                let kind = EventKind::StreamItem {
                    path: refs(),
                    head,
                    data: TailBytes(data),
                };
                let mut found = read_routed(whole(&mut buf, 0, Ok(kind))).unwrap();
                assert_eq!(found.kind, RoutedKind::Item);
                assert!(is_here(&found), "the path is the event's");
                assert_eq!(found.rest.read(), Ok(head));
                assert_eq!(found.rest.read::<TailBytes<'_>>().unwrap().0, data);
            }
        }
        let kind = EventKind::StreamSideband {
            path: refs(),
            sideband: StreamSideband::User(UNib32(9)),
        };
        let mut found = read_routed(whole(&mut buf, 0, Ok(kind))).unwrap();
        assert_eq!(found.kind, RoutedKind::Sideband);
        assert_eq!(found.rest.read(), Ok(StreamSideband::User(UNib32(9))));

        assert!(read_routed(whole(&mut buf, 5, Ok(EventKind::Written))).is_none());
        let failed = WwError::new(1, ErrorKind::BadPath);
        assert!(read_routed(whole(&mut buf, 5, Err(failed))).is_none());
        assert!(read_routed(&[]).is_none(), "an empty message is no event");
    }

    #[test]
    fn read_reply_reads_what_a_decode_does() {
        let mut buf = [0; 64];
        for seq in SEQS {
            for data in DATA {
                let value = EventKind::Value {
                    data: TailBytes(data),
                };
                let read = read_reply(whole(&mut buf, seq, Ok(value))).unwrap();
                assert!(matches!(read, (s, Reply::Ran(d)) if s == seq && d == data));
            }
            let written = read_reply(whole(&mut buf, seq, Ok(EventKind::Written))).unwrap();
            assert!(matches!(written, (s, Reply::Ran([])) if s == seq));
            let error = WwError::new(300, ErrorKind::UserStr("no"));
            let (s, Reply::Failed(error)) = read_reply(whole(&mut buf, seq, Err(error))).unwrap()
            else {
                panic!("not the error");
            };
            assert_eq!((s, error.err_seq), (seq, 300));
            let kind = ErrorKind::from_ww_bytes(error.kind).unwrap();
            assert!(matches!(kind, ErrorKind::UserStr("no")));
        }
        let item = EventKind::StreamData {
            path: RefVec::Slice { slice: PATHS[1] },
            data: TailBytes(&[1]),
        };
        let other = read_reply(whole(&mut buf, 0, Ok(item))).unwrap();
        assert!(matches!(other, (0, Reply::Other)));
        assert!(read_reply(&[]).is_err());
    }

    #[test]
    fn read_queued_reads_only_queued() {
        let mut buf = [0; 64];
        for seq in SEQS {
            for wait in [0, 127, 90_000] {
                let queued = EventKind::Queued {
                    wait: Millis::new(UVlq32(wait)),
                };
                let event = whole(&mut buf, seq, Ok(queued));
                assert_eq!(read_queued(event), Some((seq, Millis::new(wait))));
            }
            assert_eq!(
                read_queued(whole(&mut buf, seq, Ok(EventKind::Written))),
                None
            );
            let error = WwError::new(6, ErrorKind::BadPath);
            assert_eq!(read_queued(whole(&mut buf, seq, Err(error))), None);
        }
        assert_eq!(read_queued(&[]), None);
    }

    #[test]
    fn error_bytes_are_the_error() {
        let detail = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        let kinds = [
            ErrorKind::BadPath,
            ErrorKind::UserStr(""),
            ErrorKind::UserStr("a longer text, two nibbles of length"),
            ErrorKind::UserBytes(RefVec::Slice { slice: &detail }),
        ];
        for (kind, err_seq) in kinds.into_iter().zip([0, 7, 300, u32::MAX]) {
            let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
            let error = WwError::new(err_seq, kind);
            let expected = error.to_ww_bytes(&mut a).unwrap();
            let bytes = ErrorBytes::read(&mut BufReader::new(expected)).unwrap();
            let mut wr = BufWriter::new(&mut b);
            bytes.write(&mut wr).unwrap();
            assert_eq!(wr.finish_and_take().unwrap(), expected);
        }
    }

    const PATHS: [&[ResourceIndex]; 3] = [
        &[],
        &crate::resource_path([3]),
        &crate::resource_path([0, 7, 1000]),
    ];

    #[test]
    fn value_event_as_whole() {
        for seq in SEQS {
            for data in DATA {
                let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
                let expected = whole(
                    &mut a,
                    seq,
                    Ok(EventKind::Value {
                        data: TailBytes(data),
                    }),
                );
                assert_eq!(ser_value_event(&mut b, seq, data).unwrap(), expected);
            }
            let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
            let expected = whole(
                &mut a,
                seq,
                Ok(EventKind::Value {
                    data: TailBytes(&[]),
                }),
            );
            let unit = ser_unit_return_event(&mut b, seq).unwrap();
            if seq == 0 {
                assert!(unit.is_empty());
            } else {
                assert_eq!(unit, expected);
            }
            let expected = whole(&mut a, seq, Ok(EventKind::Written));
            let written = ser_written_event(&mut b, seq).unwrap();
            assert_eq!(written, if seq == 0 { &[] } else { expected });
        }
    }

    #[test]
    fn err_event_as_whole() {
        let errors = || {
            [
                WwError::response_ser_failed(5),
                WwError::not_supported(123),
                WwError::new(
                    0xff,
                    ErrorKind::UserBytes(RefVec::Slice {
                        slice: &[0xaa, 0xbb, 0xcc],
                    }),
                ),
            ]
        };
        for seq in SEQS {
            for (error, again) in errors().into_iter().zip(errors()) {
                let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
                let expected = whole(&mut a, seq, Err(error));
                assert_eq!(ser_err_event(&mut b, seq, again).unwrap(), expected);
            }
        }
    }

    #[test]
    fn stream_data_bytes_event_as_whole() {
        for seq in SEQS {
            for path in PATHS {
                for data in DATA {
                    let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
                    let expected = whole(
                        &mut a,
                        seq,
                        Ok(EventKind::StreamData {
                            path: RefVec::Slice { slice: path },
                            data: TailBytes(data),
                        }),
                    );
                    let built = ser_stream_data_bytes_event(&mut b, seq, path, data).unwrap();
                    assert_eq!(built, expected);
                }
            }
        }
    }

    #[test]
    fn stream_sideband_event_as_whole() {
        let sidebands = [
            StreamSideband::Open,
            StreamSideband::Close,
            StreamSideband::SizeHint(UNib32(1000)),
            StreamSideband::Ack {
                backfill: Some(UVlq64(5)),
                have: UVlq64(70_000),
                grant: ww_si::Bytes::new(UVlq32(512)),
            },
        ];
        for seq in SEQS {
            for path in PATHS {
                for sideband in sidebands {
                    let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
                    let expected = whole(
                        &mut a,
                        seq,
                        Ok(EventKind::StreamSideband {
                            path: RefVec::Slice { slice: path },
                            sideband,
                        }),
                    );
                    let built = ser_stream_sideband_event(&mut b, seq, path, sideband).unwrap();
                    assert_eq!(built, expected);
                    assert_eq!(
                        ser_ok_event(
                            &mut a,
                            seq,
                            EventKind::StreamSideband {
                                path: RefVec::Slice { slice: path },
                                sideband,
                            }
                        )
                        .unwrap(),
                        built
                    );
                }
            }
        }
    }

    #[test]
    fn too_small_scratch_is_an_error() {
        let mut b = [0u8; 4];
        assert!(ser_value_event(&mut b, 1, &[0; 8]).is_err());
        assert!(
            ser_stream_data_bytes_event(&mut b, 1, &crate::resource_path([1]), &[0; 8]).is_err()
        );
        assert!(ser_err_event(&mut b[..1], 1000, WwError::not_supported(123)).is_err());
    }
}
