//! Times the spans a connect opens ([wire_weaver_client::connect_spans]).

use std::time::{Duration, Instant};

use tracing::Subscriber;
use tracing::span::{Attributes, Id};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;
use wire_weaver_client::connect_spans as spans;

/// The spans [PhaseTimes] reports, outer ones before the ones they hold.
pub const PHASE_SPANS: [&str; 10] = [
    spans::CONNECT,
    spans::VALIDATE,
    spans::SELECT,
    spans::SCAN,
    spans::ROUTE,
    spans::LINK,
    spans::OPEN,
    spans::HANDSHAKE,
    spans::LEARN,
    spans::INTROSPECT,
];

/// What happened to a phase of a connect, by the name of its span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// It started.
    Started(&'static str),
    /// It ended after this time.
    Ended(&'static str, Duration),
}

/// A `tracing` layer that reports when each phase of a connect starts and ends.
///
/// A connect opens some spans on the event loop's own thread or task, so the layer goes into the global subscriber.
pub struct PhaseTimes<F> {
    report: F,
}

/// When a phase's span was created, in its extensions.
struct Started(Instant);

impl<F: Fn(Phase) + Send + Sync + 'static> PhaseTimes<F> {
    /// Calls `report` on the thread that opens or closes the phase's span, so it must be quick.
    pub fn new(report: F) -> Self {
        Self { report }
    }
}

impl<F, S> Layer<S> for PhaseTimes<F>
where
    F: Fn(Phase) + Send + Sync + 'static,
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let name = attrs.metadata().name();
        if !PHASE_SPANS.contains(&name) {
            return;
        }
        let Some(span) = ctx.span(id) else { return };
        span.extensions_mut().insert(Started(Instant::now()));
        (self.report)(Phase::Started(name));
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let elapsed = span.extensions().get::<Started>().map(|s| s.0.elapsed());
        if let Some(elapsed) = elapsed {
            (self.report)(Phase::Ended(span.name(), elapsed));
        }
    }
}

/// What a person reads for the phase of `span`; none for the spans that hold other phases.
pub(crate) fn title(span: &str) -> Option<&'static str> {
    Some(match span {
        spans::VALIDATE => "check config",
        spans::SCAN => "scan devices",
        spans::ROUTE => "ask hub",
        spans::OPEN => "open device",
        spans::HANDSHAKE => "version handshake",
        spans::LEARN => "learn API",
        _ => return None,
    })
}
