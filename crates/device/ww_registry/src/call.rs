//! Functions clients call.

use core::cell::Cell as Unsync;
use core::marker::PhantomData;
use core::ptr::NonNull;

use critical_section::Mutex;
use shrink_wrap::{BufReader, BufWriter};
use wire_weaver::CommonError;
use ww_device::mount::flat::Refusal;

use crate::cell::{too_long, undecodable};
use crate::value::{Shape, Value};

/// The function behind a method, without its types. A Rust function becomes one through [Handler], a [Trigger] is
/// one, and the C interface has its own, over a C function.
pub trait Callee: Sync {
    /// How clients see the argument number `at`, `None` past the last one.
    fn argument(&self, at: usize) -> Option<Shape>;

    /// How clients see the return value, `None` when there is none.
    fn returns(&self) -> Option<Shape>;

    /// Decode `args`, run, write the return value. In the firmware's loop, or where the server is polled for one
    /// registered [in the interrupt](crate::Registry::callee_in_interrupt), which never waits.
    ///
    /// # Errors
    ///
    /// [Refusal::Undecodable] for bytes that aren't the arguments: nothing ran. Otherwise the function's refusal.
    fn call(&self, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal>;
}

/// What a function registered as a method returns: nothing, a [Value], or a `Result` of either with a
/// [CommonError] such as `Busy`, which the client gets as its error.
pub trait Output {
    /// How clients see it, `None` for nothing.
    const SHAPE: Option<Shape>;

    /// Write it for the client.
    ///
    /// # Errors
    ///
    /// The function's own error, or [Refusal::TooLong].
    fn write(self, output: &mut BufWriter<'_>) -> Result<(), Refusal>;
}

impl Output for () {
    const SHAPE: Option<Shape> = None;

    fn write(self, _output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

impl<T: Value> Output for T {
    const SHAPE: Option<Shape> = Some(T::SHAPE);

    fn write(self, output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        T::write(&self.to_raw(), output).map_err(too_long)
    }
}

impl<T: Output> Output for Result<T, CommonError<'static>> {
    const SHAPE: Option<Shape> = T::SHAPE;

    fn write(self, output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.map_err(Refusal::Common)?.write(output)
    }
}

/// A function or a closure without captures that can be a method: up to four arguments, each a [Value], and an
/// [Output]. `Signature` is found by the compiler.
pub trait Handler<Signature>: Copy + 'static {
    /// How clients see the arguments.
    const ARGUMENTS: &'static [Shape];
    /// How clients see the return value.
    const RETURNS: Option<Shape>;

    /// Decode the arguments, call, write the return value.
    ///
    /// # Errors
    ///
    /// Those of [Callee::call].
    fn handle(self, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal>;
}

macro_rules! handlers {
    ($(($($arg:ident $value:ident),*))*) => {$(
        impl<Func, Ret, $($arg),*> Handler<fn($($arg),*) -> Ret> for Func
        where
            Func: Fn($($arg),*) -> Ret + Copy + 'static,
            Ret: Output,
            $($arg: Value),*
        {
            const ARGUMENTS: &'static [Shape] = &[$($arg::SHAPE),*];
            const RETURNS: Option<Shape> = Ret::SHAPE;

            fn handle(self, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
                let mut args = BufReader::new(args);
                $(let $value = $arg::read(&mut args)
                    .map_err(undecodable)
                    .and_then(|raw| $arg::from_raw(raw).ok_or(Refusal::Undecodable))?;)*
                _ = &mut args;
                self($($value),*).write(output)
            }
        }
    )*};
}

handlers!(()(A a)(A a, B b)(A a, B b, C c)(A a, B b, C c, D d));

/// The [Callee] of a function without a size: the type alone names it.
pub(crate) struct Function<F, S>(PhantomData<fn() -> (F, S)>);

impl<F: Handler<S>, S: 'static> Function<F, S> {
    /// The callee of `function`.
    pub(crate) fn of(function: F) -> &'static dyn Callee {
        const {
            assert!(
                size_of::<F>() == 0,
                "a method is a function or a closure without captures: share values through a static Cell"
            );
        };
        _ = function;
        const { &Function::<F, S>(PhantomData) }
    }
}

impl<F: Handler<S>, S: 'static> Callee for Function<F, S> {
    fn argument(&self, at: usize) -> Option<Shape> {
        F::ARGUMENTS.get(at).copied()
    }

    fn returns(&self) -> Option<Shape> {
        F::RETURNS
    }

    fn call(&self, args: &[u8], output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        // SAFETY: a `Function<F, S>` is only made by `of`, which was given a value of `F`, so `F` has values. Its size
        // is 0, checked there at compile time: a read of it touches no memory, and an aligned dangling pointer is
        // valid for that. `F` is `Copy`, so another value of it skips no drop and breaks no uniqueness.
        let function = unsafe { NonNull::<F>::dangling().read() };
        function.handle(args, output)
    }
}

/// A method that only leaves a mark for the loop. Its caller has the answer before the work is done, and several calls
/// are one piece of work.
///
/// ```
/// use ww_registry::Trigger;
///
/// static HOME: Trigger = Trigger::new();
///
/// // app.trigger("home", &HOME);
/// if HOME.take() {
///     // drive the axes home: this may take seconds
/// }
/// ```
pub struct Trigger(Mutex<Unsync<bool>>);

impl Trigger {
    /// A trigger nobody pulled yet.
    pub const fn new() -> Self {
        Trigger(Mutex::new(Unsync::new(false)))
    }

    /// Whether a client called since the last `take`; several calls count as one.
    pub fn take(&self) -> bool {
        critical_section::with(|cs| self.0.borrow(cs).replace(false))
    }

    /// Pull it from the firmware itself.
    pub fn pull(&self) {
        critical_section::with(|cs| self.0.borrow(cs).set(true));
    }
}

impl Default for Trigger {
    fn default() -> Self {
        Self::new()
    }
}

impl Callee for Trigger {
    fn argument(&self, _at: usize) -> Option<Shape> {
        None
    }

    fn returns(&self) -> Option<Shape> {
        None
    }

    fn call(&self, _args: &[u8], _output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.pull();
        Ok(())
    }
}
