//! Frames of a capture: [Record]s from a [CaptureSource], of which [Candump] is one.

use std::io::{self, BufRead, Read};
use std::sync::Arc;
use std::time::Duration;

use ww_link::can::{CLASSIC_FRAME_LEN, FD_FRAME_LEN};

/// The longest line [Candump] reads, in bytes. A CAN FD frame takes under 200.
pub const LINE_MAX: usize = 512;

/// The flag of an error frame in the identifier of SocketCAN.
const ERROR_FLAG: u32 = 0x2000_0000;
const EXTENDED_MASK: u32 = 0x1FFF_FFFF;
const STANDARD_MASK: u32 = 0x7FF;

/// One frame of a capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// When, by the clock of the capture: mostly UTC since 1970.
    pub time: Duration,
    /// The CAN interface it came from, `can0`.
    pub interface: Arc<str>,
    /// The frame.
    pub frame: Frame,
}

/// What an interface saw on the bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A data frame.
    Data {
        /// The identifier, 11 or 29 bits.
        id: u32,
        /// Whether the identifier has 29 bits.
        extended: bool,
        /// Whether it is a CAN FD frame.
        fd: bool,
        /// The payload.
        data: Vec<u8>,
    },
    /// A remote frame.
    Remote {
        /// The identifier, 11 or 29 bits.
        id: u32,
        /// Whether the identifier has 29 bits.
        extended: bool,
    },
    /// An error that the interface reports, as SocketCAN's error frames say it.
    Error {
        /// The error class bits, `CAN_ERR_*` of Linux's `can/error.h`.
        class: u32,
        /// The payload, which says more about the class.
        data: Vec<u8>,
    },
}

/// A source of captured frames in the order of the bus: a log file, a logic analyzer, a live interface.
pub trait CaptureSource {
    /// The next frame, `None` at the end. After an error the source goes on with what comes next, except after
    /// [CaptureError::Read], which ends it.
    fn next_record(&mut self) -> Option<Result<Record, CaptureError>>;
}

/// Why a source has no frame to give.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    /// The capture can't be read further.
    #[error("the capture can't be read")]
    Read(#[source] io::Error),
    /// A line is no frame. It is skipped.
    #[error("line {line}: {reason}")]
    Line {
        /// Its number, from 1.
        line: u64,
        /// What is wrong with it.
        reason: LineError,
    },
}

/// What is wrong with a line of a `candump -L` log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LineError {
    /// Longer than [LINE_MAX].
    #[error("longer than {} bytes", LINE_MAX)]
    TooLong,
    /// Not UTF-8.
    #[error("not text")]
    NotText,
    /// It doesn't start with a time in parentheses.
    #[error("no time such as (1700000000.123456)")]
    NoTime,
    /// Nothing after the time.
    #[error("no interface after the time")]
    NoInterface,
    /// Nothing of the form `ID#DATA` after the interface.
    #[error("no frame such as 123#0102")]
    NoFrame,
    /// The identifier is neither 3 nor 8 hex digits, or too large.
    #[error("the identifier is not 3 or 8 hex digits in range")]
    BadId,
    /// The payload is not pairs of hex digits.
    #[error("the payload is not pairs of hex digits")]
    BadData,
    /// More payload than a frame of its kind holds.
    #[error("more payload than a frame holds")]
    TooManyBytes,
}

/// Reads the log format of `candump -L`: `(1700000000.123456) can0 00000123#0102` in each line. Empty lines are
/// skipped, as is what follows the frame.
#[derive(Debug)]
pub struct Candump<R> {
    reader: R,
    line: Vec<u8>,
    /// Lines read.
    number: u64,
    /// The interface of the last record, which the next one mostly shares.
    interface: Arc<str>,
    ended: bool,
}

enum Line {
    Whole,
    TooLong,
    End,
}

impl<R: BufRead> Candump<R> {
    /// Reads the log from `reader`.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: Vec::new(),
            number: 0,
            interface: Arc::from(""),
            ended: false,
        }
    }

    /// Reads the next line into `line`, at most [LINE_MAX] bytes of it.
    fn read_line(&mut self) -> io::Result<Line> {
        self.line.clear();
        // one more for the line feed
        let limit = LINE_MAX as u64 + 1;
        let read = self
            .reader
            .by_ref()
            .take(limit)
            .read_until(b'\n', &mut self.line)?;
        if read == 0 {
            return Ok(Line::End);
        }
        self.number += 1;
        if read <= LINE_MAX || self.line.last() == Some(&b'\n') {
            return Ok(Line::Whole);
        }
        self.reader.skip_until(b'\n')?;
        Ok(Line::TooLong)
    }

    /// The frame in `line`, `None` for an empty one.
    fn record(&mut self) -> Result<Option<Record>, LineError> {
        let text = std::str::from_utf8(&self.line).map_err(|_| LineError::NotText)?;
        let mut fields = text.split_ascii_whitespace();
        let Some(time) = fields.next() else {
            return Ok(None);
        };
        let time = time
            .strip_prefix('(')
            .and_then(|time| time.strip_suffix(')'))
            .and_then(parse_time)
            .ok_or(LineError::NoTime)?;
        let interface = fields.next().ok_or(LineError::NoInterface)?;
        let frame = parse_frame(fields.next().ok_or(LineError::NoFrame)?)?;
        if *self.interface != *interface {
            self.interface = Arc::from(interface);
        }
        Ok(Some(Record {
            time,
            interface: Arc::clone(&self.interface),
            frame,
        }))
    }
}

impl<R: BufRead> CaptureSource for Candump<R> {
    fn next_record(&mut self) -> Option<Result<Record, CaptureError>> {
        while !self.ended {
            let record = match self.read_line() {
                Ok(Line::Whole) => self.record(),
                Ok(Line::TooLong) => Err(LineError::TooLong),
                Ok(Line::End) => {
                    self.ended = true;
                    return None;
                }
                Err(error) => {
                    self.ended = true;
                    return Some(Err(CaptureError::Read(error)));
                }
            };
            match record {
                Ok(None) => {}
                Ok(Some(record)) => return Some(Ok(record)),
                Err(reason) => {
                    let line = self.number;
                    return Some(Err(CaptureError::Line { line, reason }));
                }
            }
        }
        None
    }
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// `1700000000.123456`, with 1 to 9 digits after the point.
fn parse_time(text: &str) -> Option<Duration> {
    let (secs, fraction) = text.split_once('.')?;
    if !is_digits(secs) || !is_digits(fraction) || fraction.len() > 9 {
        return None;
    }
    let mut nanos: u32 = fraction.parse().ok()?;
    for _ in fraction.len()..9 {
        nanos *= 10;
    }
    Some(Duration::new(secs.parse().ok()?, nanos))
}

/// `123#0102`, `00000123#R`, `00000123##10102` (CAN FD, the first digit its flags) or `20000004#..` (an error).
fn parse_frame(text: &str) -> Result<Frame, LineError> {
    let (id_text, rest) = text.split_once('#').ok_or(LineError::NoFrame)?;
    if !id_text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(LineError::BadId);
    }
    let raw = u32::from_str_radix(id_text, 16).map_err(|_| LineError::BadId)?;
    let extended = match id_text.len() {
        3 if raw <= STANDARD_MASK => false,
        8 if raw <= EXTENDED_MASK | ERROR_FLAG => true,
        _ => return Err(LineError::BadId),
    };
    let id = raw & EXTENDED_MASK;
    if rest.starts_with(['R', 'r']) {
        return Ok(Frame::Remote { id, extended });
    }
    let (fd, digits) = match rest.strip_prefix('#') {
        Some(fd) => {
            let (flags, digits) = fd.split_at_checked(1).ok_or(LineError::BadData)?;
            if !flags.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(LineError::BadData);
            }
            (true, digits)
        }
        // `_9` to `_F` after 8 bytes: the raw DLC
        None => (false, rest.split_once('_').map_or(rest, |(data, _)| data)),
    };
    let data = hex::decode(digits).map_err(|_| LineError::BadData)?;
    let longest = if fd { FD_FRAME_LEN } else { CLASSIC_FRAME_LEN };
    if data.len() > longest {
        return Err(LineError::TooManyBytes);
    }
    if raw & ERROR_FLAG != 0 {
        return Ok(Frame::Error { class: id, data });
    }
    Ok(Frame::Data {
        id,
        extended,
        fd,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(log: &[u8]) -> Vec<Result<Record, String>> {
        let mut source = Candump::new(log);
        std::iter::from_fn(|| source.next_record())
            .map(|record| record.map_err(|e| e.to_string()))
            .collect()
    }

    fn frame(text: &str) -> Result<Frame, LineError> {
        parse_frame(text)
    }

    fn data(id: u32, extended: bool, fd: bool, data: &[u8]) -> Result<Frame, LineError> {
        let data = data.to_vec();
        Ok(Frame::Data {
            id,
            extended,
            fd,
            data,
        })
    }

    #[test]
    fn frames_of_every_form() {
        assert_eq!(frame("123#0102"), data(0x123, false, false, &[1, 2]));
        assert_eq!(frame("123#"), data(0x123, false, false, &[]));
        assert_eq!(
            frame("1FFFFFFF#aB"),
            data(0x1FFF_FFFF, true, false, &[0xAB])
        );
        assert_eq!(
            frame("00000123##5010203"),
            data(0x123, true, true, &[1, 2, 3])
        );
        assert_eq!(
            frame("123#0102030405060708_9"),
            data(0x123, false, false, &[1, 2, 3, 4, 5, 6, 7, 8])
        );
        let remote = Frame::Remote {
            id: 0x123,
            extended: false,
        };
        assert_eq!(frame("123#R"), Ok(remote.clone()));
        assert_eq!(frame("123#R8"), Ok(remote));
        assert_eq!(
            frame("20000040#00"),
            Ok(Frame::Error {
                class: 0x40,
                data: vec![0]
            })
        );
    }

    #[test]
    fn frames_that_are_none() {
        assert_eq!(frame("123"), Err(LineError::NoFrame));
        for id in [
            "",
            "+12",
            "12",
            "800",
            "1234",
            "40000000",
            "123456789",
            "é1",
        ] {
            assert_eq!(frame(&format!("{id}#00")), Err(LineError::BadId), "{id}");
        }
        for payload in ["0", "0g", "#", "#g00", "#é", "é"] {
            let text = format!("123#{payload}");
            assert_eq!(frame(&text), Err(LineError::BadData), "{payload}");
        }
        let nine = "00".repeat(9);
        assert_eq!(frame(&format!("123#{nine}")), Err(LineError::TooManyBytes));
        let long = "00".repeat(65);
        let text = format!("123##0{long}");
        assert_eq!(frame(&text), Err(LineError::TooManyBytes));
    }

    #[test]
    fn times() {
        let time = Duration::new(1_700_000_000, 123_456_000);
        assert_eq!(parse_time("1700000000.123456"), Some(time));
        assert_eq!(parse_time("0.000000001"), Some(Duration::from_nanos(1)));
        for text in ["1", "1.", ".1", "-1.0", "1.+1", "1.0000000001"] {
            assert_eq!(parse_time(text), None, "{text}");
        }
        assert_eq!(parse_time("99999999999999999999.0"), None);
    }

    #[test]
    fn a_bad_line_does_not_stop_the_source() {
        let mut log = b"(1.0) can0 123#01\n\nhello\n(1.0)\n(1.0) can0\n\xff\n".to_vec();
        log.extend(vec![b'x'; 5 * LINE_MAX]);
        log.extend(b"\r\n(2.5) can1 123#02 T\r\n(3.0) can1 123#03");
        let got = read(&log);
        let errors: Vec<&str> = got
            .iter()
            .filter_map(|r| r.as_ref().err().map(String::as_str))
            .collect();
        assert_eq!(
            errors,
            [
                "line 3: no time such as (1700000000.123456)",
                "line 4: no interface after the time",
                "line 5: no frame such as 123#0102",
                "line 6: not text",
                "line 7: longer than 512 bytes",
            ]
        );
        let records: Vec<_> = got.into_iter().filter_map(Result::ok).collect();
        let times: Vec<u128> = records.iter().map(|r| r.time.as_millis()).collect();
        assert_eq!(times, [1000, 2500, 3000]);
        assert_eq!(&*records[2].interface, "can1");
    }

    #[test]
    fn the_longest_line() {
        let start = "(1.0) can0 123#01 ";
        let fits = format!("{start}{}\n", "x".repeat(LINE_MAX - start.len()));
        assert!(read(fits.as_bytes())[0].is_ok());
        let over = format!("{start}{}\n", "x".repeat(LINE_MAX + 1 - start.len()));
        let got = read(over.as_bytes());
        assert_eq!(got, [Err("line 1: longer than 512 bytes".to_owned())]);
    }

    #[test]
    fn a_read_error_ends_the_source() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("unplugged"))
            }
        }
        let mut source = Candump::new(io::BufReader::new(Broken));
        let first = source.next_record();
        assert!(matches!(first, Some(Err(CaptureError::Read(_)))));
        assert!(source.next_record().is_none());
    }
}
