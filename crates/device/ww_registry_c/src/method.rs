//! C functions as methods, and what one of them asks and answers while it runs.

use core::cell::Cell;
use core::ffi::{c_char, c_void};
use core::mem::MaybeUninit;

use critical_section::Mutex;
use shrink_wrap::{BufReader, BufWriter, Error};
use ww_error::Detail;
use ww_registry::{CALL_LEN_MAX, Callee, CommonError, Refusal, SetupErrorKind, Shape};

use crate::app::{Inner, WwApp, WwCallback, text, with};
use crate::choice;
use crate::error::{WW_BAD_LENGTH, WW_BAD_TYPE, WW_NULL, WW_OK, WW_WRONG_TIME};
use crate::item::Item;
use crate::raw::{CType, Plain, TYPES};
use crate::room::{Room, fill};
use crate::text::{self as texts, copy_out};
use crate::units;

/// The most arguments of a method.
const ARGUMENTS_MAX: usize = 4;

/// A call of a method, `ww_call` of the header: C code sees no more than a pointer to it.
#[repr(C)]
pub struct WwCall {
    _opaque: [u8; 0],
}

/// What a method with arguments or a return value runs, `ww_function` of the header.
pub type WwFunction = unsafe extern "C" fn(*mut c_void, *mut WwCall);

/// The function of a method.
#[derive(Clone, Copy)]
pub(crate) enum Run {
    /// It takes and returns nothing.
    Callback(WwCallback),
    /// It asks for its arguments and gives its return value.
    Call(WwFunction, Signature),
}

/// The arguments and the return value of a method, in the caller's memory.
#[derive(Clone, Copy)]
pub(crate) struct Signature {
    names: &'static [&'static str],
    /// One for each name, then the return value; `None` where nothing was declared yet.
    shapes: &'static [Declared],
}

type Declared = Mutex<Cell<Option<Shape>>>;

impl Signature {
    /// Room for the arguments `names`, `position, speed`, and a return value.
    fn new(room: &mut Room, names: &'static str) -> Result<Self, SetupErrorKind> {
        let all = || {
            let names = names.trim();
            let list = names.split(',').map(str::trim);
            list.take(if names.is_empty() { 0 } else { usize::MAX })
        };
        let count = all().count();
        if count > ARGUMENTS_MAX {
            return Err(SetupErrorKind::BadArguments);
        }
        let full = SetupErrorKind::TableFull;
        // an item's room holds a shape and a name: that of the return value has the first name, and so on
        let room = room.places::<Pair, 1>(count + 1).ok_or(full)?;
        let (shapes, list) = split(room);
        let shapes = fill(shapes, (0..=count).map(|_| Mutex::new(Cell::new(None))));
        let names = fill(list, all());
        Ok(Signature {
            names: names.ok_or(full)?,
            shapes: shapes.ok_or(full)?,
        })
    }

    /// The names of the arguments.
    pub fn names(&self) -> &'static [&'static str] {
        self.names
    }

    fn shape(&self, at: usize) -> Option<Shape> {
        let place = self.shapes.get(at)?;
        critical_section::with(|cs| place.borrow(cs).get())
    }

    fn argument(&self, at: usize) -> Option<Shape> {
        // one without a type is a mistake that stops the start; till then it counts as an argument
        (at < self.names.len()).then(|| self.shape(at).unwrap_or(Shape::Bool))
    }

    fn returns(&self) -> Option<Shape> {
        self.shape(self.names.len())
    }

    /// Whether every argument has a type.
    pub fn is_complete(&self) -> bool {
        (0..self.names.len()).all(|at| self.shape(at).is_some())
    }

    /// The type of the next argument.
    fn declare_argument(&self, shape: Shape) -> Result<(), SetupErrorKind> {
        let next = (0..self.names.len()).find(|at| self.shape(*at).is_none());
        self.declare(next.ok_or(SetupErrorKind::BadArguments)?, shape)
    }

    fn declare_return(&self, shape: Shape) -> Result<(), SetupErrorKind> {
        match self.returns() {
            Some(_) => Err(SetupErrorKind::BadArguments),
            None => self.declare(self.names.len(), shape),
        }
    }

    fn declare(&self, at: usize, shape: Shape) -> Result<(), SetupErrorKind> {
        let place = self.shapes.get(at).ok_or(SetupErrorKind::BadArguments)?;
        critical_section::with(|cs| place.borrow(cs).set(Some(shape)));
        Ok(())
    }

    /// Whether a call fits the queue that waits for the loop.
    fn fits_queue(&self) -> bool {
        let arguments = (0..self.names.len()).filter_map(|at| self.shape(at));
        let len = arguments.map(|shape| wire_len(&shape)).sum::<usize>();
        let output = self.returns().map_or(0, |shape| wire_len(&shape));
        len.max(output) <= CALL_LEN_MAX
    }
}

/// What an item's room holds for a [Signature]: a shape and a name.
type Pair = (Declared, &'static str);

/// The room of `n` pairs as places for `n` shapes and, behind them, `n` names.
fn split(
    room: &'static mut [MaybeUninit<Pair>],
) -> (
    &'static mut [MaybeUninit<Declared>],
    &'static mut [MaybeUninit<&'static str>],
) {
    const {
        assert!(
            align_of::<Declared>() >= align_of::<&'static str>(),
            "a name can follow a shape"
        );
        assert!(
            size_of::<Pair>() >= size_of::<Declared>() + size_of::<&'static str>(),
            "room for both"
        );
    };
    let len = room.len();
    let start = room.as_mut_ptr().cast::<Declared>();
    // SAFETY: `len` pairs have room for as many shapes and names by the check above. The pairs are aligned for a
    // shape, the end of a shape for a name. The room is borrowed for good and split in two parts that don't overlap
    unsafe {
        (
            core::slice::from_raw_parts_mut(start.cast(), len),
            core::slice::from_raw_parts_mut(start.add(len).cast(), len),
        )
    }
}

/// Bytes of the longest value on the wire, at least.
fn wire_len(shape: &Shape) -> usize {
    match shape {
        Shape::Bool | Shape::Number(_) => Plain::of(shape).map_or(0, Plain::size),
        // and its length
        Shape::Text(len_max) => {
            usize::try_from(*len_max).map_or(usize::MAX, |len| len.saturating_add(4))
        }
        Shape::Choice(_) => 4,
    }
}

/// A C function behind a method.
pub(crate) struct Function {
    pub run: Run,
    pub context: *mut c_void,
}

impl Function {
    /// `None` for one that takes and returns nothing.
    pub fn signature(&self) -> Option<Signature> {
        match self.run {
            Run::Callback(_) => None,
            Run::Call(_, signature) => Some(signature),
        }
    }
}

// SAFETY: `context` is only handed back to the C function, which the header says where it runs
unsafe impl Sync for Function {}

impl Callee for Function {
    fn argument(&self, at: usize) -> Option<Shape> {
        match self.run {
            Run::Callback(_) => None,
            Run::Call(_, signature) => signature.argument(at),
        }
    }

    fn returns(&self) -> Option<Shape> {
        match self.run {
            Run::Callback(_) => None,
            Run::Call(_, signature) => signature.returns(),
        }
    }

    fn call(&self, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        let (run, signature) = match self.run {
            Run::Callback(run) => {
                // SAFETY: `run` is a C function that takes the context it was registered with
                unsafe { run(self.context) };
                return Ok(());
            }
            Run::Call(run, signature) => (run, signature),
        };
        let mut passed = [Passed::Nothing; ARGUMENTS_MAX];
        let mut rd = BufReader::new(args);
        for (at, value) in passed.iter_mut().enumerate() {
            if let Some(shape) = signature.argument(at) {
                *value = Passed::read(&shape, &mut rd).map_err(|_: Error| Refusal::Undecodable)?;
            }
        }
        let mut call = Call {
            passed,
            returns: signature.returns(),
            output,
            answer: Answer::Open,
        };
        let handle: *mut Call<'_, '_> = &mut call;
        // SAFETY: `run` is a C function that takes the context it was registered with, and a call that lives until it
        // returns
        unsafe { run(self.context, handle.cast()) };
        match call.answer {
            Answer::Refused(reason) => Err(refused(reason)),
            Answer::TooLong => Err(Refusal::TooLong),
            Answer::Open if call.returns.is_some() => {
                Err(refused("the method gave no return value"))
            }
            Answer::Open | Answer::Given => Ok(()),
        }
    }
}

fn refused(reason: &'static str) -> Refusal {
    let reason = Detail::text(reason);
    Refusal::Common(CommonError::Refused { reason })
}

/// What a [WwCall] points to.
struct Call<'a, 'w> {
    passed: [Passed<'a>; ARGUMENTS_MAX],
    returns: Option<Shape>,
    output: &'a mut BufWriter<'w>,
    answer: Answer,
}

/// An argument.
#[derive(Clone, Copy)]
enum Passed<'a> {
    Nothing,
    Plain(Plain, u64),
    Text(&'a str),
    Choice(u8),
}

/// What the method answered so far.
#[derive(Clone, Copy)]
enum Answer {
    Open,
    /// The return value is written.
    Given,
    Refused(&'static str),
    /// The return value didn't fit.
    TooLong,
}

impl<'a> Passed<'a> {
    fn read(shape: &Shape, rd: &mut BufReader<'a>) -> Result<Self, Error> {
        if let Some(plain) = Plain::of(shape) {
            return plain.read(rd).map(|bits| Passed::Plain(plain, bits));
        }
        match shape {
            Shape::Choice(def) => choice::read(def, rd).map(Passed::Choice),
            Shape::Text(len_max) => {
                let text = rd.read_str()?;
                // a 0 inside would cut the text in C
                let is_long = u32::try_from(text.len()).map_or(true, |len| len > *len_max);
                if is_long || text.bytes().any(|byte| byte == 0) {
                    return Err(Error::MaxLenExceeded);
                }
                Ok(Passed::Text(text))
            }
            Shape::Bool | Shape::Number(_) => Ok(Passed::Nothing),
        }
    }
}

impl Call<'_, '_> {
    fn passed(&self, at: usize) -> Passed<'_> {
        self.passed.get(at).copied().unwrap_or(Passed::Nothing)
    }

    /// Write the return value with `write` when it is of the type that `is_type` accepts.
    fn give(
        &mut self,
        is_type: impl FnOnce(&Shape) -> bool,
        write: impl FnOnce(&mut BufWriter<'_>) -> Result<(), Error>,
    ) -> u8 {
        if !self.returns.is_some_and(|shape| is_type(&shape)) {
            return WW_BAD_TYPE;
        }
        if !matches!(self.answer, Answer::Open) {
            return WW_WRONG_TIME;
        }
        match write(&mut *self.output) {
            Ok(()) => {
                self.answer = Answer::Given;
                WW_OK
            }
            Err(_) => {
                self.answer = Answer::TooLong;
                WW_BAD_LENGTH
            }
        }
    }
}

/// The call at `call`.
///
/// # Safety
///
/// `call` is null or what the library gave to the function that still runs, used by nothing else during `'c`.
unsafe fn call_at<'c>(call: *mut WwCall) -> Option<&'c mut Call<'c, 'c>> {
    // SAFETY: by this function's own condition; made by `Function::call`
    unsafe { call.cast::<Call<'c, 'c>>().as_mut() }
}

/// Copy the argument number `at` of the type `T` to `value`.
///
/// # Safety
///
/// `call` is null or that of the running method. `value` is null or a variable of the type.
unsafe fn argument<T: CType>(call: *mut WwCall, at: usize, value: *mut T) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    if value.is_null() {
        return WW_NULL;
    }
    match call.passed(at) {
        Passed::Plain(plain, bits) if plain == T::PLAIN => {
            // SAFETY: not null, and a variable by this function's own condition
            unsafe { value.write(T::from_bits(bits)) };
            WW_OK
        }
        _ => WW_BAD_TYPE,
    }
}

/// Return `value` to the caller.
///
/// # Safety
///
/// `call` is null or that of the running method.
unsafe fn give<T: CType>(call: *mut WwCall, value: T) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    call.give(
        |shape| Plain::of(shape) == Some(T::PLAIN),
        |output| T::PLAIN.write(value.to_bits(), output),
    )
}

macro_rules! arguments {
    ($(fn $name:ident($ty:ty);)*) => {$(
        /// Copy an argument to `value`, the first is number 0.
        ///
        /// # Safety
        ///
        /// `call` is null or that of the running method. `value` is null or a variable of the type.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(call: *mut WwCall, at: usize, value: *mut $ty) -> u8 {
            // SAFETY: by this function's own conditions
            unsafe { argument(call, at, value) }
        }
    )*};
}

arguments! {
    fn ww_arg_bool(bool);
    fn ww_arg_u8(u8);
    fn ww_arg_u16(u16);
    fn ww_arg_u32(u32);
    fn ww_arg_u64(u64);
    fn ww_arg_i8(i8);
    fn ww_arg_i16(i16);
    fn ww_arg_i32(i32);
    fn ww_arg_i64(i64);
    fn ww_arg_f32(f32);
    fn ww_arg_f64(f64);
}

macro_rules! returns {
    ($(fn $name:ident($ty:ty);)*) => {$(
        /// Return `value` to the caller.
        ///
        /// # Safety
        ///
        /// `call` is null or that of the running method.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(call: *mut WwCall, value: $ty) -> u8 {
            // SAFETY: by this function's own condition
            unsafe { give(call, value) }
        }
    )*};
}

returns! {
    fn ww_return_bool(bool);
    fn ww_return_u8(u8);
    fn ww_return_u16(u16);
    fn ww_return_u32(u32);
    fn ww_return_u64(u64);
    fn ww_return_i8(i8);
    fn ww_return_i16(i16);
    fn ww_return_i32(i32);
    fn ww_return_i64(i64);
    fn ww_return_f32(f32);
    fn ww_return_f64(f64);
}

/// Copy a text argument with its 0 into an array of `size` bytes.
///
/// # Safety
///
/// `call` is null or that of the running method. `value` is null or an array of `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_arg_text(
    call: *mut WwCall,
    at: usize,
    value: *mut c_char,
    size: usize,
) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    match call.passed(at) {
        // SAFETY: by this function's own condition
        Passed::Text(text) => unsafe { copy_out(text, value, size) },
        _ => WW_BAD_TYPE,
    }
}

/// Copy the number of an enum's value to `value`.
///
/// # Safety
///
/// `call` is null or that of the running method. `value` is null or a variable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_arg_choice(call: *mut WwCall, at: usize, value: *mut u8) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    if value.is_null() {
        return WW_NULL;
    }
    match call.passed(at) {
        Passed::Choice(number) => {
            // SAFETY: not null, and a variable by this function's own condition
            unsafe { value.write(number) };
            WW_OK
        }
        _ => WW_BAD_TYPE,
    }
}

/// Return a text, which is copied.
///
/// # Safety
///
/// `call` is null or that of the running method. `value` is null or a string ending with 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_return_text(call: *mut WwCall, value: *const c_char) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    // SAFETY: by this function's own condition
    let text = match unsafe { text(value) } {
        Ok(text) => text,
        Err(code) => return code,
    };
    if let Some(Shape::Text(len_max)) = call.returns
        && u32::try_from(text.len()).map_or(true, |len| len > len_max)
    {
        return WW_BAD_LENGTH;
    }
    call.give(
        |shape| matches!(shape, Shape::Text(_)),
        |output| output.write_str(text),
    )
}

/// Return a value of an enum by its number.
///
/// # Safety
///
/// `call` is null or that of the running method.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_return_choice(call: *mut WwCall, value: u8) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    call.give(
        |shape| matches!(shape, Shape::Choice(def) if choice::is_value(def, value)),
        |output| output.write_unib32(value.into()),
    )
}

/// Answer the caller with an error that says `reason`, in place of a return value.
///
/// # Safety
///
/// `call` is null or that of the running method. `reason` is null or a string ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_refuse(call: *mut WwCall, reason: *const c_char) -> u8 {
    // SAFETY: by this function's own condition
    let Some(call) = (unsafe { call_at(call) }) else {
        return WW_NULL;
    };
    // SAFETY: by this function's own condition
    match unsafe { text(reason) } {
        Ok(reason) => {
            call.answer = Answer::Refused(reason);
            WW_OK
        }
        Err(code) => code,
    }
}

/// A function without arguments that clients call, run by [ww_run](crate::ww_run).
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name` is null or a string ending with 0 that stays as it is. `run`
/// may be called with `context` from where [ww_run](crate::ww_run) is called.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwCallback>,
    context: *mut c_void,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { callback(app, name, run, context, Item::Method) }
}

/// A function clients call that can't wait for [ww_run](crate::ww_run).
///
/// # Safety
///
/// As for [ww_method], with [ww_received](crate::ww_received) in place of [ww_run](crate::ww_run).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method_in_interrupt(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwCallback>,
    context: *mut c_void,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { callback(app, name, run, context, Item::MethodInInterrupt) }
}

/// Register the function as the `kind` of item.
///
/// # Safety
///
/// As for [ww_method] or [ww_method_in_interrupt], by the `kind`.
unsafe fn callback(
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
        let run = Run::Callback(run);
        with(app, |inner| {
            inner.add(name, kind(Function { run, context }))
        })
    }
}

/// A function with arguments or a return value that clients call, run by [ww_run](crate::ww_run).
///
/// # Safety
///
/// As for [ww_method]; `arguments` is null or a string ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method_with(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwFunction>,
    context: *mut c_void,
    arguments: *const c_char,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { function(app, name, run, context, arguments, Item::Method) }
}

/// The same for one that can't wait for [ww_run](crate::ww_run).
///
/// # Safety
///
/// As for [ww_method_in_interrupt]; `arguments` is null or a string ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_method_with_in_interrupt(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwFunction>,
    context: *mut c_void,
    arguments: *const c_char,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { function(app, name, run, context, arguments, Item::MethodInInterrupt) }
}

/// Register the function as the `kind` of item.
///
/// # Safety
///
/// As for [ww_method_with] or [ww_method_with_in_interrupt], by the `kind`.
unsafe fn function(
    app: *mut WwApp,
    name: *const c_char,
    run: Option<WwFunction>,
    context: *mut c_void,
    arguments: *const c_char,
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
        let arguments = match text(arguments) {
            Ok(arguments) => arguments,
            Err(WW_NULL) => "",
            Err(code) => return code,
        };
        with(app, |inner| {
            inner.add_with(name, |room| {
                let run = Run::Call(run, Signature::new(room, arguments)?);
                Ok(kind(Function { run, context }))
            })
        })
    }
}

/// Which part of a method a declaration is about.
#[derive(Clone, Copy)]
enum Part {
    Argument,
    Return,
}

/// Give `part` of the method registered last the shape that `make` makes.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
unsafe fn declare(
    app: *mut WwApp,
    part: Part,
    make: impl FnOnce(&mut Room) -> Result<Shape, SetupErrorKind>,
) -> u8 {
    let declare = |inner: &mut Inner| {
        inner.declare(|signature, room, waits| {
            let shape = make(room)?;
            match part {
                Part::Argument => signature.declare_argument(shape),
                Part::Return => signature.declare_return(shape),
            }?;
            match waits && !signature.fits_queue() {
                true => Err(SetupErrorKind::CallTooLong),
                false => Ok(()),
            }
        })
    };
    // SAFETY: by this function's own condition
    unsafe { with(app, declare) }
}

/// Declare a `part` of the type number `plain` in `unit`.
///
/// # Safety
///
/// As for [ww_argument].
unsafe fn declare_plain(app: *mut WwApp, part: Part, plain: u8, unit: *const c_char) -> u8 {
    let Some(plain) = TYPES.get(usize::from(plain)) else {
        return WW_BAD_TYPE;
    };
    // SAFETY: by this function's own conditions
    unsafe {
        let unit = match text(unit) {
            Ok(unit) => unit,
            Err(WW_NULL) => "",
            Err(code) => return code,
        };
        declare(app, part, |_| {
            units::shape(*plain, unit).ok_or(SetupErrorKind::UnknownUnit)
        })
    }
}

/// Declare a `part` that is a text in an array of `size` bytes.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
unsafe fn declare_text(app: *mut WwApp, part: Part, size: usize) -> u8 {
    let Some(shape) = texts::shape(size) else {
        return WW_BAD_LENGTH;
    };
    // SAFETY: by this function's own condition
    unsafe { declare(app, part, |_| Ok(shape)) }
}

/// Declare a `part` that is an enum.
///
/// # Safety
///
/// As for [ww_argument_choice].
unsafe fn declare_choice(
    app: *mut WwApp,
    part: Part,
    type_name: *const c_char,
    names: *const c_char,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe {
        let (type_name, names) = match (text(type_name), text(names)) {
            (Ok(type_name), Ok(names)) => (type_name, names),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        declare(app, part, |room| {
            choice::definition(room, type_name, names).map(Shape::Choice)
        })
    }
}

/// The type and the unit of the next argument of the method registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `unit` is null or a string ending with 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_argument(app: *mut WwApp, r#type: u8, unit: *const c_char) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { declare_plain(app, Part::Argument, r#type, unit) }
}

/// The next argument is a text that the method copies into an array of `size` bytes.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_argument_text(app: *mut WwApp, size: usize) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { declare_text(app, Part::Argument, size) }
}

/// The next argument is an enum.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `type_name` and `names` are null or strings ending with 0 that stay
/// as they are.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_argument_choice(
    app: *mut WwApp,
    type_name: *const c_char,
    names: *const c_char,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { declare_choice(app, Part::Argument, type_name, names) }
}

/// The type and the unit of the return value of the method registered last.
///
/// # Safety
///
/// As for [ww_argument].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_returns(app: *mut WwApp, r#type: u8, unit: *const c_char) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { declare_plain(app, Part::Return, r#type, unit) }
}

/// The return value is a text of an array of `size` bytes.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_returns_text(app: *mut WwApp, size: usize) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { declare_text(app, Part::Return, size) }
}

/// The return value is an enum.
///
/// # Safety
///
/// As for [ww_argument_choice].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_returns_choice(
    app: *mut WwApp,
    type_name: *const c_char,
    names: *const c_char,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { declare_choice(app, Part::Return, type_name, names) }
}

#[cfg(test)]
mod tests {
    use core::ptr::null_mut;

    use ww_registry::ChoiceDef;

    use super::*;
    use crate::memory::Memory;

    static MODE: ChoiceDef = ChoiceDef {
        name: "Mode",
        variants: &["Off", "Heat"],
    };

    /// What `move_to` saw.
    #[derive(Debug, Default, PartialEq)]
    struct Seen {
        position: f32,
        steps: u16,
        note: String,
        mode: u8,
        codes: Vec<u8>,
    }

    /// Asks for every argument, for some of them wrongly, and returns twice.
    unsafe extern "C" fn move_to(context: *mut c_void, call: *mut WwCall) {
        // SAFETY: the test gives a `Seen` and the library a call; every array has the length it is said to have
        unsafe {
            let seen = &mut *context.cast::<Seen>();
            let mut note = [0; 8];
            seen.codes = vec![
                ww_arg_f32(call, 0, &mut seen.position),
                ww_arg_u16(call, 1, &mut seen.steps),
                ww_arg_text(call, 2, note.as_mut_ptr(), note.len()),
                ww_arg_choice(call, 3, &mut seen.mode),
                ww_arg_f32(call, 1, &mut seen.position),
                ww_arg_u16(call, 4, &mut seen.steps),
                ww_arg_u16(call, 1, null_mut()),
                ww_arg_u16(null_mut(), 1, &mut seen.steps),
                ww_arg_text(call, 2, note.as_mut_ptr(), 2),
                ww_return_u8(call, 1),
                ww_return_u32(call, 0x0403_0201),
                ww_return_u32(call, 5),
            ];
            seen.note = text(note.as_ptr()).expect("a text").to_owned();
        }
    }

    unsafe extern "C" fn refuses(_context: *mut c_void, call: *mut WwCall) {
        // SAFETY: a call and a literal
        assert_eq!(unsafe { ww_refuse(call, c"not homed".as_ptr()) }, WW_OK);
    }

    unsafe extern "C" fn forgets(_context: *mut c_void, _call: *mut WwCall) {}

    fn call(function: &Function, args: &[u8]) -> Result<Vec<u8>, Refusal> {
        let mut buf = [0; 32];
        let mut output = BufWriter::new(&mut buf);
        function.call(args, &mut output)?;
        Ok(output.finish().expect("it fits").to_vec())
    }

    fn number(plain: Plain) -> Shape {
        units::shape(plain, "").expect("no unit is known")
    }

    #[test]
    fn a_function_gets_its_arguments_and_returns() {
        static MEMORY: Memory<128> = Memory::new();
        let mut room = Room::new(uninit(MEMORY.take()));
        let names = "position, steps ,note, mode";
        let signature = Signature::new(&mut room, names).expect("there is room");
        assert_eq!(signature.names(), ["position", "steps", "note", "mode"]);
        assert!(!signature.is_complete());
        for shape in [
            number(f32::PLAIN),
            number(u16::PLAIN),
            Shape::Text(7),
            Shape::Choice(&MODE),
        ] {
            assert_eq!(signature.declare_argument(shape), Ok(()));
        }
        assert!(signature.is_complete() && signature.fits_queue());
        let one_more = signature.declare_argument(Shape::Bool);
        assert_eq!(one_more, Err(SetupErrorKind::BadArguments));
        assert_eq!(signature.declare_return(number(u32::PLAIN)), Ok(()));

        let mut seen = Seen::default();
        let context = (&raw mut seen).cast::<c_void>();
        let function = |run| Function {
            run: Run::Call(run, signature),
            context,
        };
        let mut buf = [0; 32];
        let mut args = BufWriter::new(&mut buf);
        f32::PLAIN
            .write(1.5f32.to_bits().into(), &mut args)
            .expect("it fits");
        u16::PLAIN.write(300, &mut args).expect("it fits");
        args.write_str("left").expect("it fits");
        args.write_unib32(1).expect("it fits");
        let args = args.finish().expect("it fits").to_vec();

        let ran = function(move_to);
        assert_eq!(call(&ran, &args).expect("it returns"), [1, 2, 3, 4]);
        // nothing runs with arguments cut short
        assert!(matches!(call(&ran, &args[..3]), Err(Refusal::Undecodable)));
        for run in [refuses as WwFunction, forgets] {
            let refused = call(&function(run), &args);
            assert!(matches!(
                refused,
                Err(Refusal::Common(CommonError::Refused { .. }))
            ));
        }
        let codes = vec![
            WW_OK,
            WW_OK,
            WW_OK,
            WW_OK,
            WW_BAD_TYPE,
            WW_BAD_TYPE,
            WW_NULL,
            WW_NULL,
            WW_BAD_LENGTH,
            WW_BAD_TYPE,
            WW_OK,
            WW_WRONG_TIME,
        ];
        let expected = Seen {
            position: 1.5,
            steps: 300,
            note: "left".to_owned(),
            mode: 1,
            codes,
        };
        assert_eq!(seen, expected);
    }

    #[test]
    fn a_long_list_of_names_and_a_short_room_are_mistakes() {
        static MEMORY: Memory<128> = Memory::new();
        let mut room = Room::new(uninit(MEMORY.take()));
        let five = Signature::new(&mut room, "a, b, c, d, e").err();
        assert_eq!(five, Some(SetupErrorKind::BadArguments));
        let none = Signature::new(&mut room, "").expect("there is room");
        assert!(none.names().is_empty() && none.is_complete());
        let full = Signature::new(&mut Room::new(&mut []), "a").err();
        assert_eq!(full, Some(SetupErrorKind::TableFull));
    }

    /// The memory as room for items.
    fn uninit<const N: usize>(words: &'static mut [u64; N]) -> &'static mut [MaybeUninit<Item>] {
        let len = size_of_val(words) / size_of::<Item>();
        // SAFETY: long enough, borrowed for good, and an item is aligned to 8 at most, as `ww_new` checks
        unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), len) }
    }
}
