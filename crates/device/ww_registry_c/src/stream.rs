//! Streams of C: a queue in the firmware's own memory, filled from any context.

use core::cell::Cell;
use core::ffi::{c_char, c_void};

use critical_section::Mutex;
use shrink_wrap::series::SeriesColumns;
use shrink_wrap::{BufWriter, Error};
use ww_registry::stream::{
    BATCH_ITEMS_MAX, Backlog, Batch, StreamSource, items_that_fit, write_items,
};
use ww_registry::{NumberType, SetupErrorKind, Shape};

use crate::app::{WwApp, is_close, text, with};
use crate::error::{WW_BAD_LENGTH, WW_BAD_TYPE, WW_NULL, WW_OK, WW_QUEUE_FULL, WW_WRONG_TIME};
use crate::raw::{CType, Plain, TYPES};
use crate::units;

/// What the header's `WW_STREAM` counts before the items.
pub(crate) const STREAM_LEN: usize = 8 + 12 * size_of::<usize>();

const _: () = {
    assert!(
        size_of::<WwStream>() <= STREAM_LEN,
        "WW_STREAM_LEN is too small"
    );
    assert!(
        is_close(STREAM_LEN, size_of::<WwStream>()),
        "WW_STREAM_LEN is too large"
    );
    assert!(
        align_of::<WwStream>() <= align_of::<u64>(),
        "the header aligns to 8"
    );
    assert!(STREAM_LEN.is_multiple_of(8), "the items are aligned to 8");
};

/// A stream: at the front of its memory, the items behind it.
#[repr(C)]
pub struct WwStream {
    /// [READY] once the rest is written: the firmware's memory is zeros before.
    ready: Mutex<Cell<u32>>,
    /// Which places hold items.
    backlog: Mutex<Cell<Backlog>>,
    plain: Plain,
    shape: Shape,
    /// Room for the items, behind this head.
    items: *mut u8,
    /// Items the memory has room for.
    capacity: usize,
}

/// Marks a stream that was registered.
const READY: u32 = 0x5354_5257;

// SAFETY: `items` is only used in a critical section
unsafe impl Sync for WwStream {}

/// Run `$body` with `$ty` as the Rust type of `$plain`.
macro_rules! with_type {
    ($plain:expr, $ty:ident => $body:expr) => {
        match $plain {
            Plain::Bool => with_type!(@ $ty, bool, $body),
            Plain::Number(NumberType::U8) => with_type!(@ $ty, u8, $body),
            Plain::Number(NumberType::U16) => with_type!(@ $ty, u16, $body),
            Plain::Number(NumberType::U32) => with_type!(@ $ty, u32, $body),
            Plain::Number(NumberType::U64) => with_type!(@ $ty, u64, $body),
            Plain::Number(NumberType::I8) => with_type!(@ $ty, i8, $body),
            Plain::Number(NumberType::I16) => with_type!(@ $ty, i16, $body),
            Plain::Number(NumberType::I32) => with_type!(@ $ty, i32, $body),
            Plain::Number(NumberType::I64) => with_type!(@ $ty, i64, $body),
            Plain::Number(NumberType::F32) => with_type!(@ $ty, f32, $body),
            Plain::Number(NumberType::F64) => with_type!(@ $ty, f64, $body),
        }
    };
    (@ $ty:ident, $real:ty, $body:expr) => {{
        type $ty = $real;
        $body
    }};
}

impl WwStream {
    /// The item in the place number `at`.
    ///
    /// # Safety
    ///
    /// `at` is below the capacity.
    unsafe fn item(&self, at: usize) -> *mut u8 {
        // SAFETY: inside the memory by this function's own condition
        unsafe { self.items.add(at * self.plain.size()) }
    }

    fn push(&self, bits: u64) -> u8 {
        critical_section::with(|cs| {
            let backlog = self.backlog.borrow(cs);
            let mut now = backlog.get();
            let place = now.push(self.capacity);
            backlog.set(now);
            match place {
                Some(place) => {
                    // SAFETY: a place below the capacity, used in critical sections only
                    unsafe { self.plain.store(self.item(place), bits) };
                    WW_OK
                }
                None => WW_QUEUE_FULL,
            }
        })
    }

    fn backlog(&self) -> Backlog {
        critical_section::with(|cs| self.backlog.borrow(cs).get())
    }

    fn change<R>(&self, change: impl FnOnce(&mut Backlog) -> R) -> R {
        critical_section::with(|cs| {
            let backlog = self.backlog.borrow(cs);
            let mut now = backlog.get();
            let result = change(&mut now);
            backlog.set(now);
            result
        })
    }

    /// Write the oldest `items` items, of the type `T`.
    fn write_as<T: CType + for<'i> SeriesColumns<'i>>(
        &self,
        items: usize,
        batch: &mut BufWriter<'_>,
    ) -> Result<(), Error> {
        let backlog = self.backlog();
        let mut copy = [T::from_bits(0); BATCH_ITEMS_MAX];
        let copy = copy.get_mut(..items).ok_or(Error::LenTooLong)?;
        for (at, item) in copy.iter_mut().enumerate() {
            let place = backlog.place(at, self.capacity);
            // SAFETY: `Backlog` gives places below the capacity, used in critical sections only
            let bits = critical_section::with(|_| unsafe { self.plain.load(self.item(place)) });
            *item = T::from_bits(bits);
        }
        write_items(copy.iter(), batch)
    }
}

impl StreamSource for WwStream {
    fn shape(&self) -> Shape {
        self.shape
    }

    fn waiting(&self, len_max: usize) -> Batch {
        let batch = self.backlog().batch(self.capacity, BATCH_ITEMS_MAX);
        let items = with_type!(self.plain, T => items_that_fit::<T>(batch.items, len_max));
        Batch { items, ..batch }
    }

    // the poll is the only one that takes items out, so those that wait stay as they are between two sections
    fn write(&self, items: usize, batch: &mut BufWriter<'_>) -> Result<(), Error> {
        with_type!(self.plain, T => self.write_as::<T>(items, batch))
    }

    fn remove(&self, batch: Batch) {
        self.change(|backlog| backlog.remove(self.capacity, batch));
    }

    fn clear(&self) -> u32 {
        self.change(Backlog::clear)
    }

    fn dropped(&self) -> u32 {
        self.backlog().dropped()
    }
}

/// Whether the memory at `stream` is a registered stream's.
///
/// # Safety
///
/// `stream` is memory of the header's `WW_STREAM`, aligned and not null.
unsafe fn is_ready(stream: *const WwStream) -> bool {
    critical_section::with(|cs| {
        // SAFETY: zeros or a stream by this function's own condition, and any bytes are a number
        let ready = unsafe { &(*stream).ready };
        ready.borrow(cs).get() == READY
    })
}

/// A stream of numbers clients open, its queue in `memory`.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name` is null or a string ending with 0 that stays as it is.
/// `memory` is null or points to `memory_len` bytes that only this library uses, zeros before the first call. `unit` is
/// null or a string ending with 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_stream(
    app: *mut WwApp,
    name: *const c_char,
    memory: *mut c_void,
    memory_len: usize,
    r#type: u8,
    unit: *const c_char,
) -> u8 {
    let stream = memory.cast::<WwStream>();
    if stream.is_null() {
        return WW_NULL;
    }
    let Some(plain) = TYPES.get(usize::from(r#type)).copied() else {
        return WW_BAD_TYPE;
    };
    let capacity = memory_len.saturating_sub(STREAM_LEN) / plain.size();
    if capacity == 0 || !memory.cast::<u64>().is_aligned() {
        return WW_BAD_LENGTH;
    }
    // SAFETY: by this function's own conditions; the items start behind the head, inside the memory
    unsafe {
        let name = match text(name) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let unit = match text(unit) {
            Ok(unit) => unit,
            Err(WW_NULL) => "",
            Err(code) => return code,
        };
        if is_ready(stream) {
            return WW_WRONG_TIME;
        }
        let items = memory.cast::<u8>().add(STREAM_LEN);
        with(app, |inner| {
            inner.add_stream(name, || {
                let shape = units::shape(plain, unit).ok_or(SetupErrorKind::UnknownUnit)?;
                let new = WwStream {
                    ready: Mutex::new(Cell::new(0)),
                    backlog: Mutex::new(Cell::new(Backlog::new())),
                    plain,
                    shape,
                    items,
                    capacity,
                };
                // an interrupt may push meanwhile: it sees no stream until the last step
                critical_section::with(|cs| {
                    stream.write(new);
                    let stream: &'static WwStream = &*stream;
                    stream.ready.borrow(cs).set(READY);
                    Ok(stream)
                })
            })
        })
    }
}

/// Put `value` into the queue of the stream at `memory`.
///
/// # Safety
///
/// `memory` is null or that of a stream, as the header's `WW_STREAM` makes it.
unsafe fn push<T: CType>(memory: *mut c_void, value: T) -> u8 {
    let stream = memory.cast::<WwStream>();
    if stream.is_null() {
        return WW_NULL;
    }
    // SAFETY: by this function's own condition; once ready it is a stream for good, and only shared references exist
    let stream = unsafe {
        if !is_ready(stream) {
            return WW_WRONG_TIME;
        }
        &*stream
    };
    if stream.plain != T::PLAIN {
        return WW_BAD_TYPE;
    }
    stream.push(value.to_bits())
}

macro_rules! pushes {
    ($(fn $name:ident($ty:ty);)*) => {$(
        /// Put an item into the queue of a stream, from any context.
        ///
        /// # Safety
        ///
        /// `stream` is null or the memory of a stream, as the header's `WW_STREAM` makes it.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(stream: *mut c_void, value: $ty) -> u8 {
            // SAFETY: by this function's own condition
            unsafe { push(stream, value) }
        }
    )*};
}

pushes! {
    fn ww_push_bool(bool);
    fn ww_push_u8(u8);
    fn ww_push_u16(u16);
    fn ww_push_u32(u32);
    fn ww_push_u64(u64);
    fn ww_push_i8(i8);
    fn ww_push_i16(i16);
    fn ww_push_i32(i32);
    fn ww_push_i64(i64);
    fn ww_push_f32(f32);
    fn ww_push_f64(f64);
}

/// How many items the stream dropped because its queue was full, 0 for what is no stream.
///
/// # Safety
///
/// `stream` is null or the memory of a stream, as the header's `WW_STREAM` makes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_dropped(stream: *mut c_void) -> u32 {
    let stream = stream.cast::<WwStream>();
    // SAFETY: by this function's own condition; a stream for good once it is ready
    unsafe {
        if stream.is_null() || !is_ready(stream) {
            return 0;
        }
        (*stream).dropped()
    }
}

#[cfg(test)]
mod tests {
    use shrink_wrap::prelude::DeserializeShrinkWrap;
    use shrink_wrap::series::Series;

    use super::*;
    use crate::app::ww_new;
    use crate::memory::Memory;

    /// The queue in C memory: items in their order over the end of the memory, drops counted, misuse refused.
    #[test]
    fn a_queue_in_memory_of_c() {
        static STORAGE: Memory<1024> = Memory::new();
        // the head and room for three items
        static ITEMS: Memory<{ STREAM_LEN / 8 + 2 }> = Memory::new();
        let storage = STORAGE.take();
        let len = size_of_val(storage);
        let memory = ITEMS.take().as_mut_ptr().cast::<c_void>();
        let (name, unit) = (c"level".as_ptr(), c"V".as_ptr());
        let (stream_len, i32_type) = (STREAM_LEN + 12, 7);
        // SAFETY: memory of this test, literals, and nulls
        unsafe {
            let app = ww_new(storage.as_mut_ptr().cast(), len, 4, c"oven".as_ptr());
            assert!(!app.is_null());
            assert_eq!(ww_push_i32(memory, 1), WW_WRONG_TIME);
            assert_eq!(ww_push_i32(core::ptr::null_mut(), 1), WW_NULL);
            let null = core::ptr::null_mut();
            assert_eq!(ww_stream(app, name, null, 64, i32_type, unit), WW_NULL);
            let too_short = ww_stream(app, name, memory, STREAM_LEN + 3, i32_type, unit);
            assert_eq!(too_short, WW_BAD_LENGTH);
            let odd = memory.byte_add(4);
            assert_eq!(
                ww_stream(app, name, odd, stream_len - 4, i32_type, unit),
                WW_BAD_LENGTH
            );
            assert_eq!(
                ww_stream(app, name, memory, stream_len, 11, unit),
                WW_BAD_TYPE
            );
            assert_eq!(
                ww_stream(app, name, memory, stream_len, i32_type, unit),
                WW_OK
            );
            assert_eq!(
                ww_stream(app, name, memory, stream_len, i32_type, unit),
                WW_WRONG_TIME
            );
            assert_eq!(ww_push_f32(memory, 1.0), WW_BAD_TYPE);

            let stream = &*memory.cast::<WwStream>();
            assert_eq!([-1, 2, 3].map(|x| ww_push_i32(memory, x)), [WW_OK; 3]);
            assert_eq!(ww_push_i32(memory, 4), WW_QUEUE_FULL);
            assert_eq!(ww_dropped(memory), 1);
            assert_eq!(next(stream), ([-1, 2, 3].to_vec(), 0));
            assert_eq!([5, 6].map(|x| ww_push_i32(memory, x)), [WW_OK; 2]);
            assert_eq!(next(stream), ([5, 6].to_vec(), 1));
            assert_eq!(next(stream), (Vec::new(), 0));
        }
    }

    /// Take the next batch: its items and those lost before them.
    fn next(stream: &WwStream) -> (Vec<i32>, u32) {
        let batch = stream.waiting(64);
        let mut buf = [0; 64];
        let mut wr = BufWriter::new(&mut buf);
        stream.write(batch.items, &mut wr).expect("it fits");
        let bytes = wr.finish().expect("it fits");
        let items = Series::<i32>::from_ww_bytes(bytes).expect("a series");
        stream.remove(batch);
        (items.iter().collect(), batch.lost)
    }
}
