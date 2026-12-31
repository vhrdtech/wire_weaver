//! The calls of the header.

use core::alloc::Layout;
use core::cell::{Cell, UnsafeCell};
use core::ffi::{CStr, c_char, c_void};

use critical_section::Mutex;
use ww_device::{Instant, RxBuffer};
use ww_registry::{
    CALLS, CallPlace, CallQueue, Frozen, NumberType, Registry, Runner, SetupErrorKind, Slot,
    Source, Trigger,
};

use crate::error::{WW_BAD_LENGTH, WW_BAD_TEXT, WW_BUSY, WW_NULL, WW_OK, WW_WRONG_TIME, code};
use crate::item::Item;
use crate::method::Signature;
use crate::raw::Plain;
use crate::room::Room;
use crate::server::{Serve, ServerBuffers, ServerRoom};
#[cfg(feature = "live")]
use crate::stream::WwStream;

/// Bytes of the longest packet either way.
pub const WW_PACKET_LEN_MAX: usize = 64;

/// Bytes of the longest request and reply.
pub(crate) const MESSAGE_LEN: usize = 256;

/// Bytes of the shortest model buffer: a mistake fits.
const MODEL_LEN_MIN: usize = 256;

/// What the header's `WW_STORAGE` counts for an app and for an item.
pub(crate) const APP_LEN: usize = 1920 + 192 * size_of::<usize>();
pub(crate) const ITEM_LEN: usize = 64 + 24 * size_of::<usize>();

/// Bytes of the pieces as [Parts] puts them one after another, with what aligns the next one.
const APP_USED: usize = padded::<WwApp>() + padded::<Buffers>();
const ITEM_USED: usize = padded::<Item>() + padded::<Slot>();

const fn padded<T>() -> usize {
    size_of::<T>().next_multiple_of(align_of::<u64>())
}

/// Whether `len` wastes at most an eighth of the bytes `used`. The header's formulas are made for 32-bit cores, so
/// others pass, and so does a build without `live`, whose slots are shorter.
pub(crate) const fn is_close(len: usize, used: usize) -> bool {
    size_of::<usize>() != 4 || cfg!(not(feature = "live")) || len <= used + used / 8
}

const _: () = {
    assert!(APP_USED <= APP_LEN, "WW_APP_LEN is too small");
    assert!(ITEM_USED <= ITEM_LEN, "WW_ITEM_LEN is too small");
    assert!(is_close(APP_LEN, APP_USED), "WW_APP_LEN is too large");
    assert!(is_close(ITEM_LEN, ITEM_USED), "WW_ITEM_LEN is too large");
};

/// Stands for an item there is no memory for.
static PULLED_BY_NONE: Trigger = Trigger::new();

/// Sends bytes to the client, `ww_send` of the header.
pub type WwSend = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool;

/// What a method runs, `ww_callback` of the header.
pub type WwCallback = unsafe extern "C" fn(*mut c_void);

/// An app, `ww_app` of the header.
pub struct WwApp {
    /// A call is running.
    is_busy: Mutex<Cell<bool>>,
    /// A client was connected at the last poll.
    is_connected: Mutex<Cell<bool>>,
    /// Runs the methods, from the start on. Beside `inner`, so that the app is polled while a method runs.
    runner: Mutex<Cell<Option<Runner>>>,
    inner: UnsafeCell<Inner>,
}

/// What one call at a time works on.
pub(crate) struct Inner {
    stage: Stage,
    /// Memory for the items of the C side.
    room: Room,
    /// The type of the item registered last, when it is a number.
    last_number: Option<NumberType>,
    /// The method registered last, whose types are declared after it; `true` for one that waits for the loop.
    open: Option<(Signature, bool)>,
    buffers: Option<ServerBuffers>,
}

/// Where an app is.
enum Stage {
    Setup(Registry),
    Served {
        server: &'static mut dyn Serve,
        api: Frozen,
    },
    /// Only while `ww_start` runs.
    Starting,
}

struct Buffers {
    server: ServerRoom,
    tx_frame: [u8; WW_PACKET_LEN_MAX],
    rx: RxBuffer<WW_PACKET_LEN_MAX, MESSAGE_LEN>,
    scratch: [u8; MESSAGE_LEN],
    events: [u8; MESSAGE_LEN],
    calls: CallQueue<[CallPlace; CALLS]>,
}

/// Where the parts of an app are in its storage.
struct Parts {
    buffers: usize,
    items: usize,
    slots: usize,
    model: usize,
}

impl Parts {
    /// `None` when the storage is too short.
    fn new(storage_len: usize, items: usize) -> Option<Self> {
        let app = Layout::new::<WwApp>();
        let (layout, buffers) = app.extend(Layout::new::<Buffers>()).ok()?;
        let (layout, items_at) = layout.extend(Layout::array::<Item>(items).ok()?).ok()?;
        let (layout, slots) = layout.extend(Layout::array::<Slot>(items).ok()?).ok()?;
        let model_len = storage_len.checked_sub(layout.size())?;
        (model_len >= MODEL_LEN_MIN).then_some(Parts {
            buffers,
            items: items_at,
            slots,
            model: layout.size(),
        })
    }
}

/// An empty API in `storage`, or null.
///
/// # Safety
///
/// `storage` is null or points to `storage_len` bytes that nothing else uses from now on. `name` is null or a string
/// ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_new(
    storage: *mut c_void,
    storage_len: usize,
    items: usize,
    name: *const c_char,
) -> *mut WwApp {
    let start = storage.cast::<u8>();
    // a name that is no text is a bad name
    // SAFETY: by this function's own conditions
    let name = match unsafe { text(name) } {
        Ok(name) => name,
        Err(WW_NULL) => return core::ptr::null_mut(),
        Err(_) => "",
    };
    if start.is_null() || !start.cast::<u64>().is_aligned() {
        return core::ptr::null_mut();
    }
    let Some(parts) = Parts::new(storage_len, items) else {
        return core::ptr::null_mut();
    };
    const {
        assert!(
            align_of::<WwApp>() <= align_of::<u64>(),
            "the header aligns to 8"
        )
    };
    const {
        assert!(
            align_of::<Item>() <= align_of::<u64>(),
            "the header aligns to 8"
        )
    };
    const {
        assert!(
            align_of::<Slot>() <= align_of::<u64>(),
            "the header aligns to 8"
        )
    };

    // SAFETY: `Parts` puts the pieces one after another inside the storage, each aligned for its type, as the start is
    // aligned to 8. Zeros are valid bytes, and the server's room asks nothing of them; the queue is written. The caller
    // gives the storage away for good, so the references are the only ones and live as long as the firmware. Items stay
    // `MaybeUninit`; each slot is written before it is referenced.
    let (buffers, free, slots, model) = unsafe {
        start.write_bytes(0, storage_len);
        let buffers = start.add(parts.buffers).cast::<Buffers>();
        (&raw mut (*buffers).calls).write(CallQueue::new());
        let slots = start.add(parts.slots).cast::<Slot>();
        for at in 0..items {
            slots.add(at).write(Slot::FREE);
        }
        (
            &mut *buffers,
            core::slice::from_raw_parts_mut(start.add(parts.items).cast(), items),
            core::slice::from_raw_parts_mut(slots, items),
            core::slice::from_raw_parts_mut(start.add(parts.model), storage_len - parts.model),
        )
    };
    let Buffers {
        server,
        tx_frame,
        rx,
        scratch,
        events,
        calls,
    } = buffers;
    let app = start.cast::<WwApp>();
    let inner = Inner {
        stage: Stage::Setup(Registry::in_parts(slots, model, calls, name)),
        room: Room::new(free),
        last_number: None,
        open: None,
        buffers: Some(ServerBuffers {
            room: server,
            tx_frame,
            rx,
            scratch,
            events,
        }),
    };
    // SAFETY: the front of the storage is the app's and aligned
    unsafe {
        app.write(WwApp {
            is_busy: Mutex::new(Cell::new(false)),
            is_connected: Mutex::new(Cell::new(false)),
            runner: Mutex::new(Cell::new(None)),
            inner: UnsafeCell::new(inner),
        });
    }
    app
}

/// Run the methods clients called.
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_run(app: *mut WwApp) -> u8 {
    if app.is_null() {
        return WW_NULL;
    }
    // SAFETY: from `ww_new`, which wrote it for good; only shared references to it exist
    let app = unsafe { &*app };
    match critical_section::with(|cs| app.runner.borrow(cs).get()) {
        None => WW_WRONG_TIME,
        Some(runner) if runner.run() => WW_OK,
        Some(_) => WW_BUSY,
    }
}

/// Whether a client is connected, as of the last [ww_received] or [ww_poll].
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_is_connected(app: *mut WwApp) -> bool {
    if app.is_null() {
        return false;
    }
    // SAFETY: from `ww_new`, which wrote it for good; only shared references to it exist
    let app = unsafe { &*app };
    critical_section::with(|cs| app.is_connected.borrow(cs).get())
}

/// Take what the client sent.
///
/// # Safety
///
/// `app` is null or from [ww_new]. `bytes` is null or points to `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_received(
    app: *mut WwApp,
    bytes: *const u8,
    len: usize,
    now_us: u64,
) -> u8 {
    if bytes.is_null() {
        return WW_NULL;
    }
    // no medium has longer ones, and a slice has a limit of its own
    if len > RECEIVED_LEN_MAX {
        return WW_BAD_LENGTH;
    }
    // SAFETY: not null and `len` bytes long by this function's own conditions
    unsafe {
        let bytes = core::slice::from_raw_parts(bytes, len);
        poll(app, Instant::from_micros(now_us), Some(bytes))
    }
}

/// Bytes [ww_received] takes at once from any medium.
const RECEIVED_LEN_MAX: usize = 0x7fff;

/// Keep the link up.
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_poll(app: *mut WwApp, now_us: u64) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { poll(app, Instant::from_micros(now_us), None) }
}

/// Serve what was received and what is due.
///
/// # Safety
///
/// `app` is null or from [ww_new].
unsafe fn poll(app: *mut WwApp, now: Instant, received: Option<&[u8]>) -> u8 {
    // SAFETY: by this function's own condition; `with` runs the closure only when there is an app
    unsafe {
        with(app, |inner| {
            let Stage::Served { server, api } = &mut inner.stage else {
                return WW_WRONG_TIME;
            };
            let code = server.poll(now, received, api);
            let is_connected = server.is_connected();
            critical_section::with(|cs| (*app).is_connected.borrow(cs).set(is_connected));
            code
        })
    }
}

/// Fix the API of `app` and serve it with what `server` makes of the buffers.
///
/// # Safety
///
/// `app` is null or from [ww_new].
pub(crate) unsafe fn start(
    app: *mut WwApp,
    server: impl FnOnce(&Frozen, ServerBuffers) -> &'static mut dyn Serve,
) -> u8 {
    // SAFETY: by this function's own condition; `with` runs the closure only when there is an app
    unsafe {
        with(app, |inner| {
            let code = inner.start(server);
            if let Stage::Served { api, .. } = &inner.stage {
                let runner = api.runner();
                critical_section::with(|cs| (*app).runner.borrow(cs).set(Some(runner)));
            }
            code
        })
    }
}

/// The string at `pointer`, or the number of what is wrong with it.
///
/// # Safety
///
/// `pointer` is null or a string ending with 0 that stays as it is.
pub(crate) unsafe fn text(pointer: *const c_char) -> Result<&'static str, u8> {
    if pointer.is_null() {
        return Err(WW_NULL);
    }
    // SAFETY: not null, and a string by this function's own condition
    let bytes = unsafe { CStr::from_ptr(pointer) };
    bytes.to_str().or(Err(WW_BAD_TEXT))
}

/// Run `call` on the app unless another call is running.
///
/// # Safety
///
/// `app` is null or from [ww_new].
pub(crate) unsafe fn with(app: *mut WwApp, call: impl FnOnce(&mut Inner) -> u8) -> u8 {
    if app.is_null() {
        return WW_NULL;
    }
    // SAFETY: from `ww_new`, which wrote it for good; only shared references to it exist
    let app = unsafe { &*app };
    if critical_section::with(|cs| app.is_busy.borrow(cs).replace(true)) {
        return WW_BUSY;
    }
    // SAFETY: `is_busy` was not set, so no other call has a reference to `inner` before it is cleared below
    let code = call(unsafe { &mut *app.inner.get() });
    critical_section::with(|cs| app.is_busy.borrow(cs).set(false));
    code
}

impl Inner {
    /// Register `item`, which moves into the caller's memory.
    pub fn add(&mut self, name: &'static str, item: Item) -> u8 {
        self.add_with(name, |_| Ok(item))
    }

    /// Register the item that `make` makes, with more of the caller's memory where it needs some.
    pub fn add_with(
        &mut self,
        name: &'static str,
        make: impl FnOnce(&mut Room) -> Result<Item, SetupErrorKind>,
    ) -> u8 {
        self.settle();
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        let made = match self.room.item() {
            Some(place) => make(&mut self.room).map(|item| &*place.write(item)),
            None => Err(SetupErrorKind::TableFull),
        };
        let item = match made {
            Ok(item) => item,
            Err(kind) => return refuse(registry, name, kind),
        };
        match item {
            Item::Variable(variable) => {
                self.last_number = match Plain::of(&variable.shape()) {
                    Some(Plain::Number(base)) => Some(base),
                    _ => None,
                };
                _ = registry.source(name, variable);
            }
            Item::Text(text) => _ = registry.source(name, text),
            Item::Choice(choice) => _ = registry.source(name, choice),
            Item::Method(function) => {
                self.open = function.signature().map(|signature| (signature, true));
                let method = registry.callee(name, function);
                name_arguments(method, self.open);
            }
            Item::MethodInInterrupt(function) => {
                self.open = function.signature().map(|signature| (signature, false));
                let method = registry.callee_in_interrupt(name, function);
                name_arguments(method, self.open);
            }
        }
        code(registry.error())
    }

    /// Register the stream that `make` makes.
    #[cfg(feature = "live")]
    pub fn add_stream(
        &mut self,
        name: &'static str,
        make: impl FnOnce() -> Result<&'static WwStream, SetupErrorKind>,
    ) -> u8 {
        self.settle();
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        match make() {
            Ok(stream) => _ = registry.stream(name, stream),
            Err(kind) => return refuse(registry, name, kind),
        }
        code(registry.error())
    }

    /// Say more about the item registered last.
    pub fn last(&mut self, change: impl FnOnce(ww_registry::Item<'_>)) -> u8 {
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        change(registry.last_item());
        code(registry.error())
    }

    /// The type of the number registered last, `None` when the last item is no number.
    pub fn last_number(&self) -> Option<NumberType> {
        self.last_number
    }

    /// Declare a type of the method registered last: `declare` gets its signature, memory for more, and whether calls
    /// of it wait for the loop.
    pub fn declare(
        &mut self,
        declare: impl FnOnce(&Signature, &mut Room, bool) -> Result<(), SetupErrorKind>,
    ) -> u8 {
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        let declared = match &self.open {
            Some((signature, waits)) => declare(signature, &mut self.room, *waits),
            // not after a method with a signature
            None => Err(SetupErrorKind::BadArguments),
        };
        if let Err(kind) = declared {
            registry.last_item().fail(kind);
        }
        code(registry.error())
    }

    /// The item registered last is complete: a method with an argument without a type is a mistake.
    fn settle(&mut self) {
        self.last_number = None;
        if let (Some((signature, _)), Stage::Setup(registry)) = (self.open.take(), &mut self.stage)
            && !signature.is_complete()
        {
            registry.last_item().fail(SetupErrorKind::BadArguments);
        }
    }

    fn start(
        &mut self,
        server: impl FnOnce(&Frozen, ServerBuffers) -> &'static mut dyn Serve,
    ) -> u8 {
        self.settle();
        let registry = match core::mem::replace(&mut self.stage, Stage::Starting) {
            Stage::Setup(registry) => registry,
            other => {
                self.stage = other;
                return WW_WRONG_TIME;
            }
        };
        let Some(buffers) = self.buffers.take() else {
            return WW_WRONG_TIME;
        };
        let api = registry.freeze();
        let error = api.error();
        let server = server(&api, buffers);
        self.stage = Stage::Served { server, api };
        code(error)
    }
}

/// Register an item that could not be made: it is there only to carry the mistake.
fn refuse(registry: &mut Registry, name: &'static str, kind: SetupErrorKind) -> u8 {
    _ = registry.trigger(name, &PULLED_BY_NONE);
    registry.last_item().fail(kind);
    code(registry.error())
}

/// Give the method the names of its arguments.
fn name_arguments(method: ww_registry::Method<'_>, signature: Option<(Signature, bool)>) {
    if let Some((signature, _)) = signature {
        _ = method.arguments(signature.names());
    }
}

#[cfg(test)]
mod tests {
    use core::ptr::null_mut;

    use super::*;
    use crate::*;

    /// Every kind of item in one storage, started over each framing and polled with noise: under Miri this checks the
    /// pieces the storage is cut into.
    #[test]
    fn a_storage_holds_every_kind_of_item() {
        static STORAGES: [memory::Memory<1536>; 3] = [const { memory::Memory::new() }; 3];
        static STREAMS: [memory::Memory<32>; 3] = [const { memory::Memory::new() }; 3];
        static VALUES: [memory::Memory<4>; 3] = [const { memory::Memory::new() }; 3];
        static UDP: memory::Memory<{ crate::server::UDP_BUFFERS_LEN / 8 }> = memory::Memory::new();
        let udp = UDP.take().as_mut_ptr().cast::<u8>();
        for (at, ((storage, stream), values)) in
            STORAGES.iter().zip(&STREAMS).zip(&VALUES).enumerate()
        {
            let storage = storage.take();
            let len = size_of_val(storage);
            let [number, choice, text, _] = values.take();
            let (stream, stream_len) = (stream.take().as_mut_ptr().cast(), 32 * 8);
            // SAFETY: memory of this test, as long as it is said to be, and literals
            unsafe {
                let app = ww_new(storage.as_mut_ptr().cast(), len, 14, c"all".as_ptr());
                let codes = [
                    ww_property_f64(app, c"f".as_ptr(), (&raw mut *number).cast(), c"V".as_ptr()),
                    ww_range_i64(app, 0, 0),
                ];
                assert_eq!(codes, [WW_OK, SetupErrorKind::BadRange as u8]);

                // the first mistake stays, so the rest is in a storage of its own
                let app = ww_new(storage.as_mut_ptr().cast(), len, 14, c"all".as_ptr());
                let codes = [
                    ww_property_i64(
                        app,
                        c"n".as_ptr(),
                        (&raw mut *number).cast(),
                        c"ms".as_ptr(),
                    ),
                    ww_range_i64(app, -5, 5),
                    ww_property_text(app, c"text".as_ptr(), (&raw mut *text).cast(), 8),
                    ww_property_choice(
                        app,
                        c"mode".as_ptr(),
                        (&raw mut *choice).cast(),
                        c"Mode".as_ptr(),
                        c"Off, Heat, Hold".as_ptr(),
                    ),
                    ww_method(app, c"reset".as_ptr(), Some(nothing), null_mut()),
                    ww_method_with(
                        app,
                        c"go".as_ptr(),
                        Some(no_call),
                        null_mut(),
                        c"to".as_ptr(),
                    ),
                    ww_argument(app, 9, c"mm".as_ptr()),
                    ww_returns_text(app, 16),
                    ww_stream(app, c"s".as_ptr(), stream, stream_len, 9, c"V".as_ptr()),
                    ww_batched(app, 20),
                    ww_doc(app, c"Of the test.".as_ptr()),
                ];
                assert_eq!(codes, [WW_OK; 11]);
                assert!(!ww_is_connected(app));
                let (send, udp_len) = (Some(sent as WwSend), crate::server::UDP_BUFFERS_LEN);
                let code = match at {
                    0 => ww_start(app, send, null_mut()),
                    1 => ww_start_serial(app, send, null_mut()),
                    _ => ww_start_udp(app, send, null_mut(), udp, udp_len),
                };
                assert_eq!(code, WW_OK);
                let noise = [0x55, 0, 1, 2, 3, 0, 0xff];
                assert_eq!(ww_received(app, noise.as_ptr(), noise.len(), 1), WW_OK);
                assert_eq!(ww_push_f32(stream, 1.0), WW_OK);
                assert_eq!(ww_poll(app, 1_000_000), WW_OK);
                assert_eq!(ww_run(app), WW_OK);
                assert!(!ww_is_connected(app));
            }
        }
    }

    unsafe extern "C" fn nothing(_context: *mut c_void) {}

    unsafe extern "C" fn no_call(_context: *mut c_void, _call: *mut WwCall) {}

    unsafe extern "C" fn sent(_context: *mut c_void, _bytes: *const u8, _len: usize) -> bool {
        true
    }
}
