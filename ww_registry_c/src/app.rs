//! The calls of the header.

use core::alloc::Layout;
use core::cell::{Cell, UnsafeCell};
use core::ffi::{CStr, c_char, c_void};
use core::mem::MaybeUninit;

use critical_section::Mutex;
use ww_device::blocking::{PacketSink, Server};
use ww_device::{Instant, RxBuffer};
use ww_link::UsbFraming;
use ww_registry::{
    CALLS, CallPlace, CallQueue, Frozen, Number, NumberType, Registry, Runner, SetupErrorKind,
    Slot, Trigger,
};

use crate::error::{WW_BAD_LENGTH, WW_BAD_TEXT, WW_BUSY, WW_NULL, WW_OK, WW_WRONG_TIME, code};
use crate::item::{Function, Item, Variable};
use crate::units;

/// Bytes of the longest packet either way.
pub const WW_PACKET_LEN_MAX: usize = 64;

/// Bytes of the longest request and reply.
const MESSAGE_LEN: usize = 256;

/// Bytes of the shortest model buffer: a mistake fits.
const MODEL_LEN_MIN: usize = 256;

/// What the header's `WW_STORAGE` counts for an app and for an item.
const APP_LEN: usize = 1536 + 192 * size_of::<usize>();
const ITEM_LEN: usize = 48 + 16 * size_of::<usize>();

const _: () = {
    assert!(
        size_of::<WwApp>() + size_of::<Buffers>() <= APP_LEN,
        "WW_APP_LEN is too small"
    );
    assert!(
        size_of::<Item>() + size_of::<Slot>() <= ITEM_LEN,
        "WW_ITEM_LEN is too small"
    );
};

/// Stands for an item there is no memory for.
static PULLED_BY_NONE: Trigger = Trigger::new();

/// Sends one packet to the client, `ww_send` of the header.
pub type WwSend = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool;

/// What a method runs, `ww_callback` of the header.
pub type WwCallback = unsafe extern "C" fn(*mut c_void);

/// An app, `ww_app` of the header.
pub struct WwApp {
    /// A call is running.
    is_busy: Mutex<Cell<bool>>,
    /// Runs the methods, from the start on. Beside `inner`, so that the app is polled while a method runs.
    runner: Mutex<Cell<Option<Runner>>>,
    inner: UnsafeCell<Inner>,
}

struct Inner {
    stage: Stage,
    /// Memory for the items of the C side, those not used yet.
    free: &'static mut [MaybeUninit<Item>],
    buffers: Option<ServerBuffers>,
}

/// Where an app is.
#[expect(
    clippy::large_enum_variant,
    reason = "the app stays in the caller's memory, which has room for the largest"
)]
enum Stage {
    Setup(Registry),
    Served {
        server: Server<'static, Sender>,
        api: Frozen,
    },
    /// Only while [ww_start] runs.
    Starting,
}

struct Buffers {
    tx_frame: [u8; WW_PACKET_LEN_MAX],
    rx: RxBuffer<WW_PACKET_LEN_MAX, MESSAGE_LEN>,
    scratch: [u8; MESSAGE_LEN],
    events: [u8; MESSAGE_LEN],
    calls: CallQueue<[CallPlace; CALLS]>,
}

/// Those of [Buffers] the server takes.
struct ServerBuffers {
    tx_frame: &'static mut [u8],
    rx: &'static mut RxBuffer<WW_PACKET_LEN_MAX, MESSAGE_LEN>,
    scratch: &'static mut [u8],
    events: &'static mut [u8],
}

/// The firmware's `send`.
struct Sender {
    send: WwSend,
    context: *mut c_void,
}

/// The firmware's `send` said that a packet was not sent.
struct NotSent;

impl PacketSink for Sender {
    type Error = NotSent;
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), NotSent> {
        // SAFETY: `send` is a C function that reads `len` bytes of the packet and takes its own context
        let is_sent = unsafe { (self.send)(self.context, packet.as_ptr(), packet.len()) };
        if is_sent { Ok(()) } else { Err(NotSent) }
    }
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
    // aligned to 8. Zeros are valid bytes; the queue among them is written. The caller gives the storage away for good, so the references are the only
    // ones and live as long as the firmware. Items stay `MaybeUninit`; each slot is written before it is referenced.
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
        tx_frame,
        rx,
        scratch,
        events,
        calls,
    } = buffers;
    let app = start.cast::<WwApp>();
    let inner = Inner {
        stage: Stage::Setup(Registry::in_parts(slots, model, calls, name)),
        free,
        buffers: Some(ServerBuffers {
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
            runner: Mutex::new(Cell::new(None)),
            inner: UnsafeCell::new(inner),
        });
    }
    app
}

/// A `bool` clients read and write.
///
/// # Safety
///
/// `app` is null or from [ww_new]. `name` is null or a string ending with 0 that stays as it is. `value` is null or a
/// variable that stays, written elsewhere under the lock or in one access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_property_bool(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut bool,
) -> u8 {
    if value.is_null() {
        return WW_NULL;
    }
    let shape = <bool as ww_registry::Value>::SHAPE;
    // SAFETY: by this function's own conditions
    unsafe {
        let name = match text(name) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let item = Item::Bool(Variable::new(value, shape));
        with(app, |inner| inner.add(name, item))
    }
}

/// A `float` clients read and write.
///
/// # Safety
///
/// As for [ww_property_bool]; `unit` is null or a string ending with 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_property_f32(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut f32,
    unit: *const c_char,
) -> u8 {
    if value.is_null() {
        return WW_NULL;
    }
    // SAFETY: by this function's own conditions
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
        let shape = units::number(NumberType::F32, unit);
        let plain = <f32 as ww_registry::Value>::SHAPE;
        let item = Item::F32(Variable::new(value, shape.unwrap_or(plain)));
        with(app, |inner| {
            let code = inner.add(name, item);
            match shape {
                Some(_) => code,
                None => inner.last(|mut item| item.fail(SetupErrorKind::UnknownUnit)),
            }
        })
    }
}

/// A function clients call, run by [ww_run].
///
/// # Safety
///
/// `app` is null or from [ww_new]. `name` is null or a string ending with 0 that stays as it is. `run` may be called
/// with `context` from where [ww_run] is called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwCallback>,
    context: *mut c_void,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { method(app, name, run, context, Item::Method) }
}

/// A function clients call that can't wait for [ww_run].
///
/// # Safety
///
/// As for [ww_method], with [ww_received] in place of [ww_run].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method_in_interrupt(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwCallback>,
    context: *mut c_void,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { method(app, name, run, context, Item::MethodInInterrupt) }
}

/// Register the function as the `kind` of item.
///
/// # Safety
///
/// As for [ww_method] or [ww_method_in_interrupt], by the `kind`.
unsafe fn method(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwCallback>,
    context: *mut c_void,
    kind: fn(Function) -> Item,
) -> u8 {
    let Some(run) = run else {
        return WW_NULL;
    };
    // SAFETY: by this function's own conditions
    unsafe {
        let name = match text(name) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let item = kind(Function { run, context });
        with(app, |inner| inner.add(name, item))
    }
}

/// A line of text about the item registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new]. `doc` is null or a string ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_doc(app: *mut WwApp, doc: *const c_char) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe {
        match text(doc) {
            Ok(doc) => with(app, |inner| inner.last(|item| _ = item.doc(doc))),
            Err(code) => code,
        }
    }
}

/// Clients can't write the item registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_read_only(app: *mut WwApp) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { with(app, |inner| inner.last(|item| _ = item.read_only())) }
}

/// The values clients may write to the `float` registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_range_f32(app: *mut WwApp, min: f32, max: f32) -> u8 {
    let limits = f32::range(min, max);
    // SAFETY: by this function's own condition
    unsafe { with(app, |inner| inner.last(|item| _ = item.limits(limits))) }
}

/// Fix the API and serve it.
///
/// # Safety
///
/// `app` is null or from [ww_new]. `send` may be called with `context` from where this, [ww_received] and [ww_poll]
/// are called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_start(
    app: *mut WwApp,
    send: Option<WwSend>,
    context: *mut c_void,
) -> u8 {
    let Some(send) = send else {
        return WW_NULL;
    };
    // SAFETY: by this function's own condition
    unsafe {
        with(app, |inner| {
            let code = inner.start(Sender { send, context });
            if let Stage::Served { api, .. } = &inner.stage {
                let runner = api.runner();
                // only the start writes it, and `with` found the app
                critical_section::with(|cs| (*app).runner.borrow(cs).set(Some(runner)));
            }
            code
        })
    }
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

/// Take a packet the client sent.
///
/// # Safety
///
/// `app` is null or from [ww_new]. `packet` is null or points to `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_received(
    app: *mut WwApp,
    packet: *const u8,
    len: usize,
    now_us: u64,
) -> u8 {
    if packet.is_null() {
        return WW_NULL;
    }
    if len > WW_PACKET_LEN_MAX {
        return WW_BAD_LENGTH;
    }
    // SAFETY: not null and `len` bytes long by this function's own conditions
    unsafe {
        let packet = core::slice::from_raw_parts(packet, len);
        with(app, |inner| {
            inner.poll(Instant::from_micros(now_us), Some(packet))
        })
    }
}

/// Keep the link up.
///
/// # Safety
///
/// `app` is null or from [ww_new].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_poll(app: *mut WwApp, now_us: u64) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { with(app, |inner| inner.poll(Instant::from_micros(now_us), None)) }
}

/// The string at `pointer`, or the number of what is wrong with it.
///
/// # Safety
///
/// `pointer` is null or a string ending with 0 that stays as it is.
unsafe fn text(pointer: *const c_char) -> Result<&'static str, u8> {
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
unsafe fn with(app: *mut WwApp, call: impl FnOnce(&mut Inner) -> u8) -> u8 {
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
    fn add(&mut self, name: &'static str, item: Item) -> u8 {
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        let free = core::mem::take(&mut self.free);
        let Some((place, rest)) = free.split_first_mut() else {
            // the registry's table is as long as this memory, so it refuses the item, whatever it is
            return code(registry.trigger(name, &PULLED_BY_NONE).error());
        };
        self.free = rest;
        match place.write(item) {
            Item::Bool(variable) => registry.source(name, variable).error(),
            Item::F32(variable) => registry.source(name, variable).error(),
            Item::Method(function) => registry.callee(name, function).error(),
            Item::MethodInInterrupt(function) => {
                registry.callee_in_interrupt(name, function).error()
            }
        }
        .map_or(WW_OK, |error| code(Some(error)))
    }

    /// Say more about the item registered last.
    fn last(&mut self, change: impl FnOnce(ww_registry::Item<'_>)) -> u8 {
        let Stage::Setup(registry) = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        change(registry.last_item());
        code(registry.error())
    }

    fn start(&mut self, sender: Sender) -> u8 {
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
        let server = Server::new(
            api.link_config(),
            sender,
            buffers.tx_frame,
            buffers.rx.assembly_buf(WW_PACKET_LEN_MAX),
            buffers.scratch,
            buffers.events,
        );
        self.stage = Stage::Served { server, api };
        code(error)
    }

    fn poll(&mut self, now: Instant, packet: Option<&[u8]>) -> u8 {
        let Stage::Served { server, api } = &mut self.stage else {
            return WW_WRONG_TIME;
        };
        // from the start on, and again after a packet that was not sent
        if !server.is_transport_up() {
            server.on_transport_up(now);
        }
        if let Some(packet) = packet {
            _ = server.on_packet(now, packet, api);
        }
        let link = server.link();
        let here = link.is_up().then(|| link.connection());
        let mut out = server.sink(now);
        if api.send_replies(|caller| Some(caller) == here, &mut out) {
            // a packet that was not sent takes the transport down, which the next call sees
            _ = out.sink.flush();
        }
        _ = server.poll(now);
        WW_OK
    }
}
