//! A mount slot served in process (SRV-81): code in the firmware's own process, a module, serves the API mounted at
//! a slot (SRV-76), with no link in between. The module is a WireWeaver server reached through bytes only, so a
//! wasm interpreter's host calls implement [Module] as well as a statically linked server ([Linked]) does.
//!
//! [ModuleSlot] holds one module for all clients of the device: the slot handler hands it each request under the slot's
//! `api` ([ModuleSlot::forward]), and the slot's backend gives it its turns ([ModuleSlot::poll]). It takes the slot's path off each request, calls the module, and sends the module's
//! replies, events and stream items to the client through the handler's [EventOut] with the slot's path in front.
//!
//! A loaded module is untrusted: everything it says is checked before it reaches the parent's [EventOut]. Its model
//! must decode as a `ww_self::ApiBundle`, and the slot hashes it itself: the module's word on its hash is never
//! taken. Each event must decode as an `Event`; a
//! reply or a request's stream data passes only under a seq the module was sent and hasn't answered; an event with
//! a path gets the slot's path in front, so it can't reach the parent's own tree; a joined path past
//! [PATH_IDS_MAX] ids or a message past the slot's buffers is dropped. A module that fails ([ModuleError::Fault]: a
//! wasm trap) is unloaded. Nothing a module sends makes the slot panic.
//!
//! Everything lives in the slot, which is set up in place in a `static` ([ModuleSlot::init]): no heap.
//!
//! On a host, feature `model` adds `ModelModule`: a module serving an API built at run time as a `ww_self` model,
//! its properties' values in a table of the host's (SRV-92).
//!
//! [EventOut]: wire_weaver::EventOut

use shrink_wrap::prelude::ShrinkWrapError;
use wire_weaver::{
    BlockingEventBuffer, BlockingEventOut, BlockingEventQueue, CallContext, Route,
    WireWeaverApiBackend,
};

pub mod flat;
#[cfg(feature = "mounts")]
mod global_paths;
#[cfg(feature = "model")]
mod model;
#[cfg(feature = "mounts")]
mod slot;
pub use flat::INTROSPECT_CHUNK_MAX;
#[cfg(feature = "mounts")]
pub use global_paths::{
    MODULE_TRAIT_DEPTH_MAX, MODULE_TRAIT_IDS_MAX, MODULE_TRAITS_MAX, ModuleTraits,
};
#[cfg(feature = "model")]
pub use model::{ModelError, ModelModule, PropertyRefusal, PropertyTable};
#[cfg(feature = "mounts")]
pub use slot::{
    CLOSABLE_MAX, Forwarding, IDENTITY_TEXT_MAX, LoadError, ModuleCounters, ModuleSlot,
    PATH_IDS_MAX,
};

/// Requests sent to a module and not answered yet; more are refused `Overloaded`.
pub const IN_FLIGHT_MAX: usize = 8;

/// A WireWeaver server in the firmware's process, served at a mount slot through a [ModuleSlot]: requests go in as
/// bytes, events and replies come out as bytes. A wasm interpreter implements it from its host calls, [Linked] for a
/// server linked into the firmware.
pub trait Module {
    /// The module's model: its server's introspection data without docs and uncompressed, a `ww_self::ApiBundle`
    /// in shrink_wrap bytes with dependency types left out (the generated `WW_SELF_BYTES_NO_DOCS`). The slot reads
    /// the crate, version and wire version a slot's `presence` names from it, and hashes it for the presence's hash:
    /// the server's own `API_HASH_NO_DOCS`, so a generated client of the module's API takes it as known. The same
    /// bytes while the module is loaded.
    fn model(&self) -> &[u8];

    /// Serve `request`, a request at the module's own absolute path. Events go to `events`, the reply is written into
    /// `reply` and returned (empty when there is none yet, or for a request without a seq).
    ///
    /// # Errors
    ///
    /// [ModuleError::Fault] when the module failed (the slot unloads it), [ModuleError::ReplyTooLong] when the
    /// reply doesn't fit `reply`.
    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError>;

    /// The module's turn outside of a request: stream items, observed property updates and deferred replies go to
    /// `events`. Nothing by default.
    ///
    /// # Errors
    ///
    /// [ModuleError::Fault] when the module failed: the slot unloads it.
    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        _ = events;
        Ok(())
    }

    /// The parent refused an event of the module that the slot had taken: called once before the next
    /// [poll](Self::poll). A module that sends the last value of something sends it again. Nothing by default.
    fn unsent(&mut self) {}
}

/// Why a [Module] couldn't serve a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ModuleError {
    /// The module failed (a wasm trap, out of fuel): it is unloaded.
    Fault,
    /// The reply doesn't fit the slot's buffer: the request is answered `ResponseSerFailed`.
    ReplyTooLong,
}

/// A server generated with `use_async = false` and linked into the firmware, as a [Module].
pub struct Linked<S> {
    /// The generated server.
    pub server: S,
    /// Its model: the generated `WW_SELF_BYTES_NO_DOCS`, see [Module::model].
    pub model: &'static [u8],
}

impl<S: WireWeaverApiBackend<Medium = ()>> Module for Linked<S> {
    fn model(&self) -> &[u8] {
        self.model
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        events
            .with_queue(|queue| {
                self.server
                    .process_bytes(&CallContext::new(0), queue, (), request, reply)
            })
            .map_err(|_| ModuleError::ReplyTooLong)
    }
}

/// Where a [Module] sends its events: messages behind their headers in the slot's buffer
/// ([wire_weaver::EventBuffer::in_band]), sent through a [wire_weaver::EventQueue], the one type a linked server's
/// dispatcher takes ([Outbox::with_queue]). A message that doesn't fit is dropped and counted
/// ([ModuleCounters::dropped]).
///
/// An event with a path gets the slot's path in front, so the longest one is that much shorter than the slot's `MSG`:
/// [room](Self::room) and `max_message_len` count with it.
pub struct Outbox<'b> {
    buf: &'b mut [u8],
    /// The longest event the slot passes on.
    len_max: usize,
    written: usize,
    dropped: u32,
}

impl<'b> Outbox<'b> {
    #[cfg(feature = "mounts")]
    fn new(buf: &'b mut [u8]) -> Self {
        Outbox {
            buf,
            len_max: usize::MAX,
            written: 0,
            dropped: 0,
        }
    }

    /// For a slot that passes on events of `len_max` bytes at most.
    #[cfg(feature = "mounts")]
    fn limited_to(mut self, len_max: usize) -> Self {
        self.len_max = len_max;
        self
    }

    /// Queue `message`, an encoded `Event`: what a wasm interpreter's host call does with the bytes the module
    /// hands it. One without a path may be as long as the slot's `MSG`: whether the slot can pass it on shows later.
    ///
    /// # Errors
    ///
    /// [OutboxFull] when it doesn't fit; it is counted as dropped.
    pub fn push(&mut self, message: &[u8]) -> Result<(), OutboxFull> {
        self.with_limit(usize::MAX, |queue| {
            queue.send_with_blocking(|free| {
                let to = free
                    .get_mut(..message.len())
                    .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
                to.copy_from_slice(message);
                Ok(message.len())
            })
        })
        .map_err(|_| OutboxFull)
    }

    /// Run `f` with a queue over what is left of the buffer, for a server's dispatcher.
    pub fn with_queue<R>(&mut self, f: impl FnOnce(&mut BlockingEventQueue<'_>) -> R) -> R {
        self.with_limit(self.max_message_len(), f)
    }

    /// [with_queue](Self::with_queue) for messages of `len_max` bytes at most.
    fn with_limit<R>(
        &mut self,
        len_max: usize,
        f: impl FnOnce(&mut BlockingEventQueue<'_>) -> R,
    ) -> R {
        let free = self.buf.get_mut(self.written..).unwrap_or_default();
        let buffer = BlockingEventBuffer::in_band_blocking(free).max_message_len(len_max);
        let result = f(&mut buffer.queue());
        self.written += buffer.queued_bytes();
        let dropped = buffer.dropped().saturating_add(buffer.refused());
        self.dropped = self.dropped.saturating_add(dropped);
        result
    }

    /// Bytes an event may have to fit what is left, and to be passed on by the slot.
    pub fn room(&mut self) -> usize {
        let len_max = self.len_max;
        self.with_queue(|queue| queue.buffer().room()).min(len_max)
    }
}

/// An [Outbox] has no room for a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct OutboxFull;

impl BlockingEventOut for Outbox<'_> {
    /// `ser` gets no more bytes than the slot passes on, so a batch it fills them with arrives.
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let len_max = self.len_max;
        self.with_queue(|queue| {
            queue.send_with_blocking(|free| {
                let len = free.len().min(len_max);
                ser(free.get_mut(..len).unwrap_or_default())
            })
        })
    }

    fn send_reply_with_blocking<F>(
        &mut self,
        route: Route,
        ser: F,
    ) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        // no path goes in front of a reply
        self.with_limit(usize::MAX, |queue| {
            queue.send_reply_with_blocking(route, ser)
        })
    }

    fn max_message_len(&self) -> usize {
        wire_weaver::in_band_capacity(self.buf.len()).min(self.len_max)
    }
}
