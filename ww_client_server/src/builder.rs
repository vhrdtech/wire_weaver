use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{
    BufWriter, Error,
    buf_writer::{BufWriterState, RevPos, UnsizedBuilder},
    tail_bytes::TailBytes,
};

use crate::{ErrorKindDiscriminants, EventKindDiscriminants, ResourceIndex};

pub struct EventBuilder {
    result_flag: BufWriterState,
}

pub struct EventKindBuilder {
    discriminant: BufWriterState,
}

pub struct ErrorBuilder {
    discriminant: BufWriterState,
    builder: UnsizedBuilder,
}

/// What [write_request] asks for: the kinds of [RequestKind](crate::RequestKind) a bus node makes of the messages
/// it gets (CBUS-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainKind<'i> {
    /// [RequestKind::Call](crate::RequestKind::Call) with the serialized arguments.
    Call(&'i [u8]),
    /// [RequestKind::Read](crate::RequestKind::Read).
    Read,
    /// [RequestKind::Write](crate::RequestKind::Write) with the serialized value.
    Write(&'i [u8]),
    /// [RequestKind::Commit](crate::RequestKind::Commit).
    Commit,
}

/// Write a request for the absolute path `path` into `buf`: the bytes of the [Request](crate::Request) without
/// linking its serializer, which covers every request kind.
///
/// # Errors
///
/// When it doesn't fit `buf`.
pub fn write_request<'b>(
    buf: &'b mut [u8],
    seq: u32,
    priority: Priority,
    path: &[ResourceIndex],
    kind: PlainKind<'_>,
) -> Result<&'b [u8], Error> {
    let (discriminant, data) = match kind {
        PlainKind::Call(args) => (0, args),
        PlainKind::Read => (2, &[][..]),
        PlainKind::Write(data) => (4, data),
        PlainKind::Commit => (13, &[][..]),
    };
    let mut wr = BufWriter::new(buf);
    write_head(&mut wr, seq, priority, path, discriminant)?;
    if matches!(kind, PlainKind::Call(_) | PlainKind::Write(_)) {
        wr.write(&TailBytes(data))?;
    }
    wr.finish_and_take()
}

/// Everything of a request up to its data. Inlined: [write_request] is the same code as if it stood there.
#[inline(always)]
fn write_head(
    wr: &mut BufWriter<'_>,
    seq: u32,
    priority: Priority,
    path: &[ResourceIndex],
    discriminant: u8,
) -> Result<(), Error> {
    wr.write_uvlq32(seq)?;
    wr.write(&priority.to_wire())?;
    // no context
    wr.write_bool(false)?;
    // `PathKind::Absolute`
    wr.write_nib_masked(0)?;
    wr.write_rev_len(path.len())?;
    for id in path {
        wr.write_unib32(id.get().0)?;
    }
    wr.write_nib_masked(discriminant)
}

/// A request whose arguments or value are serialized where they go, without a buffer of their own.
///
/// The bytes are those of [write_request] with the same data. The arguments go into [data](Self::data) between
/// [new](Self::new) and [finish](Self::finish), which know nothing of their type: a client links both once.
pub struct RequestWriter<'b> {
    wr: BufWriter<'b>,
    /// Lengths pushed from here on belong to the data
    data_at: RevPos,
    /// A read and a commit have none, not even its alignment
    has_data: bool,
}

impl<'b> RequestWriter<'b> {
    /// Starts a request; the data in `kind` is not looked at.
    ///
    /// # Errors
    ///
    /// When it doesn't fit `buf`.
    #[inline(never)]
    pub fn new(
        buf: &'b mut [u8],
        seq: u32,
        priority: Priority,
        path: &[ResourceIndex],
        kind: PlainKind<'_>,
    ) -> Result<Self, Error> {
        let discriminant = match kind {
            PlainKind::Call(_) => 0,
            PlainKind::Read => 2,
            PlainKind::Write(_) => 4,
            PlainKind::Commit => 13,
        };
        let mut wr = BufWriter::new(buf);
        write_head(&mut wr, seq, priority, path, discriminant)?;
        let has_data = matches!(kind, PlainKind::Call(_) | PlainKind::Write(_));
        if has_data {
            wr.align_byte();
        }
        let data_at = wr.rev_len_pos();
        Ok(Self {
            wr,
            data_at,
            has_data,
        })
    }

    /// Where the serialized arguments of a call or the value of a write go.
    #[inline(always)]
    pub fn data(&mut self) -> &mut BufWriter<'b> {
        &mut self.wr
    }

    /// The whole request.
    ///
    /// # Errors
    ///
    /// When it doesn't fit the buffer.
    #[inline(never)]
    pub fn finish(mut self) -> Result<&'b [u8], Error> {
        self.wr.latched()?;
        if self.has_data {
            // the lengths inside the data end the data, the path's comes after them
            let newest = self.wr.rev_len_pos();
            self.wr.encode_len_fifo(newest, self.data_at)?;
            self.wr.align_byte();
        }
        self.wr.finish_and_take()
    }
}

impl EventBuilder {
    pub fn new(seq: u32, wr: &mut BufWriter) -> Result<Self, Error> {
        wr.write_uvlq32(seq)?;
        let result_flag = wr.save_state();
        wr.write_bool(false)?;
        Ok(Self { result_flag })
    }

    pub fn finish(self, is_ok: bool, wr: &mut BufWriter<'_>) {
        let items = wr.save_state();
        wr.restore_state(self.result_flag);
        _ = wr.write_bool(is_ok);
        wr.restore_state(items);
    }
}

impl EventKindBuilder {
    pub fn new(wr: &mut BufWriter<'_>) -> Result<Self, Error> {
        let discriminant = wr.save_state();
        wr.write_nib_masked(0)?;
        Ok(Self { discriminant })
    }

    /// The builder of a kind whose nibble was written at `state` (by `dispatch::start`, SRV-52): the generated
    /// dispatcher's levels don't carry the builder up to the root, which knows where its reply starts.
    pub fn at(state: BufWriterState) -> Self {
        Self {
            discriminant: state,
        }
    }

    pub fn finish_with_kind(self, kind: EventKindDiscriminants, wr: &mut BufWriter<'_>) {
        let state = wr.save_state();
        wr.restore_state(self.discriminant);
        _ = wr.write_nib_masked(kind.discriminant());
        wr.restore_state(state);
    }
}

impl ErrorBuilder {
    pub fn new(seq: u32, wr: &mut BufWriter<'_>) -> Result<Self, Error> {
        wr.write_unib32(seq)?;
        let builder = UnsizedBuilder::new(wr)?;
        let discriminant = wr.save_state();
        wr.write_u8(0)?;
        Ok(Self {
            discriminant,
            builder,
        })
    }

    pub fn finish_with_kind(
        self,
        kind: ErrorKindDiscriminants,
        wr: &mut BufWriter<'_>,
    ) -> Result<(), Error> {
        let state = wr.save_state();
        wr.restore_state(self.discriminant);
        _ = wr.write_u8(kind.discriminant());
        wr.restore_state(state);
        self.builder.finish(wr)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use wire_weaver::{
        Priority, derive_shrink_wrap,
        shrink_wrap::{UVlq32, UVlq32Backfill, prelude::*, tail_bytes::TailBytes},
    };

    use crate::{
        Error, ErrorKind, Event, EventKind, PathKind, Request, RequestKind,
        builder::{
            ErrorBuilder, EventBuilder, EventKindBuilder, PlainKind, RequestWriter, write_request,
        },
        resource_path,
    };

    #[test]
    fn write_request_is_the_request() {
        let data = [0xAA, 0xBB];
        let kinds = [
            (
                PlainKind::Call(&data),
                RequestKind::Call {
                    args: TailBytes(&data),
                },
            ),
            (PlainKind::Read, RequestKind::Read),
            (
                PlainKind::Write(&data),
                RequestKind::Write {
                    data: TailBytes(&data),
                },
            ),
            (
                PlainKind::Write(&[]),
                RequestKind::Write {
                    data: TailBytes(&[]),
                },
            ),
            (PlainKind::Commit, RequestKind::Commit),
        ];
        let paths = [
            &resource_path([])[..],
            &resource_path([1]),
            &resource_path([2, 300, 5]),
        ];
        for (plain, kind) in &kinds {
            for path in paths {
                for seq in [0, 1, 200, u32::MAX] {
                    let request = Request {
                        seq: UVlq32Backfill(0),
                        priority: Priority::URGENT.to_wire(),
                        context: None,
                        path_kind: PathKind::absolute(path),
                        kind: kind.clone(),
                    };
                    let mut buf = [0; 48];
                    let len = request.to_ww_bytes(&mut buf).unwrap().len();
                    let expected = Request::set_seq(&mut buf[..len], seq).unwrap();
                    let mut buf = [0; 48];
                    let bytes = write_request(&mut buf, seq, Priority::URGENT, path, *plain);
                    assert_eq!(bytes.unwrap(), expected, "{plain:?} {path:?} {seq}");
                }
            }
        }
        assert!(write_request(&mut [0; 3], 1, Priority::NORMAL, paths[1], kinds[0].0).is_err());
    }

    #[test]
    fn event_builder_ok() {
        let ev = Event {
            seq: UVlq32(0xABCD),
            result: Ok(crate::EventKind::Value {
                data: TailBytes(&[0xAA, 0xBB, 0xCC]),
            }),
        };
        let mut buf = [0u8; 32];
        let ev_bytes = ev.to_ww_bytes(&mut buf).unwrap();

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let builder = EventBuilder::new(0xABCD, &mut wr).unwrap();
        EventKind::Value {
            data: TailBytes(&[0xAA, 0xBB, 0xCC]),
        }
        .ser_shrink_wrap(&mut wr)
        .unwrap();
        builder.finish(true, &mut wr);
        let builder_bytes = wr.finish_and_take().unwrap();

        assert_eq!(ev_bytes, builder_bytes);
    }

    #[test]
    fn event_builder_err() {
        let ev = Event {
            seq: UVlq32(0xABCD),
            result: Err(Error::not_supported(123)),
        };
        let mut buf = [0u8; 32];
        let ev_bytes = ev.to_ww_bytes(&mut buf).unwrap();

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let builder = EventBuilder::new(0xABCD, &mut wr).unwrap();
        Error::not_supported(123).ser_shrink_wrap(&mut wr).unwrap();
        builder.finish(false, &mut wr);
        let builder_bytes = wr.finish_and_take().unwrap();

        assert_eq!(ev_bytes, builder_bytes);
    }

    #[test]
    fn event_builder_low_level() {
        let ev = Event {
            seq: UVlq32(0xABCD),
            result: Ok(crate::EventKind::Value {
                data: TailBytes(&[0xAA, 0xBB, 0xCC, 0x03]),
            }),
        };
        let mut buf = [0u8; 32];
        let ev_bytes = ev.to_ww_bytes(&mut buf).unwrap();

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let ev_builder = EventBuilder::new(0xABCD, &mut wr).unwrap();
        let ev_kind_builder = EventKindBuilder::new(&mut wr).unwrap();
        let bytes = &[0xAAu8, 0xBB, 0xCC][..];
        bytes.ser_shrink_wrap(&mut wr).unwrap();
        ev_kind_builder.finish_with_kind(crate::EventKindDiscriminants::Value, &mut wr);
        ev_builder.finish(true, &mut wr);
        let builder_bytes = wr.finish_and_take().unwrap();

        assert_eq!(ev_bytes, builder_bytes);
    }

    #[derive_shrink_wrap]
    struct Custom<'i> {
        a: u8,
        b: RefVec<'i, u8>,
    }

    #[derive_shrink_wrap(borrowed)]
    struct Bits {
        a: bool,
    }

    fn check_in_place(data: &impl SerializeShrinkWrap, path: &[crate::ResourceIndex]) {
        let mut buf = [0u8; 64];
        let data_bytes = data.to_ww_bytes(&mut buf).unwrap();
        for kind in [PlainKind::Call(data_bytes), PlainKind::Write(data_bytes)] {
            let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
            let expected = write_request(&mut a, 200, Priority::NORMAL, path, kind).unwrap();
            let mut request =
                RequestWriter::new(&mut b, 200, Priority::NORMAL, path, kind).unwrap();
            data.ser_shrink_wrap(request.data()).unwrap();
            assert_eq!(request.finish().unwrap(), expected, "{kind:?} {path:?}");
        }
    }

    #[test]
    fn data_serialized_in_place_is_the_same_request() {
        let short = Custom {
            a: 37,
            b: RefVec::new_bytes(b"1234"),
        };
        let long = [7u8; 20];
        let long = Custom {
            a: 1,
            b: RefVec::new_bytes(&long),
        };
        for path in [
            &resource_path([])[..],
            &resource_path([1]),
            &resource_path([2, 300, 5]),
        ] {
            check_in_place(&(), path);
            check_in_place(&Bits { a: true }, path);
            check_in_place(&0x1234_5678u32, path);
            check_in_place(&short, path);
            check_in_place(&long, path);
            for kind in [PlainKind::Read, PlainKind::Commit] {
                let (mut a, mut b) = ([0u8; 64], [0u8; 64]);
                let expected = write_request(&mut a, 1, Priority::NORMAL, path, kind).unwrap();
                let request = RequestWriter::new(&mut b, 1, Priority::NORMAL, path, kind).unwrap();
                assert_eq!(request.finish().unwrap(), expected, "{kind:?} {path:?}");
            }
        }
    }

    #[test]
    fn data_that_does_not_fit_is_an_error() {
        let path = resource_path([1]);
        let mut buf = [0u8; 6];
        let kind = PlainKind::Call(&[]);
        let mut request = RequestWriter::new(&mut buf, 1, Priority::NORMAL, &path, kind).unwrap();
        // some of it latches its error, which `finish` returns
        _ = RefVec::new_bytes(&[7u8; 8]).ser_shrink_wrap(request.data());
        _ = 1u32.ser_shrink_wrap(request.data());
        request.data().write_u32_latch(1);
        assert!(request.finish().is_err());
    }

    #[test]
    fn event_builder_custom_type() {
        let custom = Custom {
            a: 37,
            b: RefVec::new_bytes(b"1234"),
        };
        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        custom.ser_shrink_wrap(&mut wr).unwrap();
        let custom_bytes = wr.finish_and_take().unwrap();

        let ev = Event {
            seq: UVlq32(0xABCD),
            result: Ok(crate::EventKind::Value {
                data: TailBytes(custom_bytes),
            }),
        };
        let mut buf = [0u8; 32];
        let ev_bytes = ev.to_ww_bytes(&mut buf).unwrap();
        println!("{ev_bytes:02x?}");

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let ev_builder = EventBuilder::new(0xABCD, &mut wr).unwrap();
        let ev_kind_builder = EventKindBuilder::new(&mut wr).unwrap();
        custom.ser_shrink_wrap(&mut wr).unwrap();
        ev_kind_builder.finish_with_kind(crate::EventKindDiscriminants::Value, &mut wr);
        ev_builder.finish(true, &mut wr);
        let builder_bytes = wr.finish_and_take().unwrap();

        println!("{builder_bytes:02x?}");
        assert_eq!(ev_bytes, builder_bytes);
    }

    #[test]
    fn error_builder() {
        let err = Error::new(
            0xFF,
            ErrorKind::UserBytes(RefVec::Slice {
                slice: &[0xAA, 0xBB, 0xCC],
            }),
        );
        let mut buf = [0u8; 32];
        let err_bytes = err.to_ww_bytes(&mut buf).unwrap();

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let err_builder = ErrorBuilder::new(0xFF, &mut wr).unwrap();
        wr.write(&&[0xAAu8, 0xBB, 0xCC][..]).unwrap();
        err_builder
            .finish_with_kind(crate::ErrorKindDiscriminants::UserBytes, &mut wr)
            .unwrap();
        let builder_bytes = wr.finish_and_take().unwrap();

        assert_eq!(err_bytes, builder_bytes);
    }

    #[derive_shrink_wrap]
    struct CustomUserError<'i> {
        a: u8,
        b: RefVec<'i, u8>,
    }

    #[test]
    fn error_builder_custom_type() {
        let mut buf = [0u8; 32];
        let custom_error = CustomUserError {
            a: 0xDD,
            b: RefVec::new_bytes(&[0xAA, 0xBB, 0xCC]),
        };
        let user_bytes = custom_error.to_ww_bytes(&mut buf).unwrap();

        let err = Error::new(3, ErrorKind::UserBytes(RefVec::new_bytes(user_bytes)));
        let mut buf = [0u8; 32];
        let err_bytes = err.to_ww_bytes(&mut buf).unwrap();
        assert_eq!(
            err_bytes,
            &[
                0x30, // error.seq (UNib32)
                0x0C, // ErrorKind discriminant (u8)
                0xDD, // custom_error.a
                0xAA, 0xBB, 0xCC, // custom_error.b
                0x03, // .b len
                0x05, // custom_error len
                0x07  // ErrorKind len
            ]
        );

        let mut buf = [0u8; 32];
        let mut wr = BufWriter::new(&mut buf);
        let err_builder = ErrorBuilder::new(3, &mut wr).unwrap();

        wr.write(&custom_error).unwrap();

        err_builder
            .finish_with_kind(crate::ErrorKindDiscriminants::UserBytes, &mut wr)
            .unwrap();
        let builder_bytes = wr.finish_and_take().unwrap();

        assert_eq!(err_bytes, builder_bytes);
    }
}
