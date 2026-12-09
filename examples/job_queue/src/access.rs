//! Who may do what: one authorization hook in front of every handler.

use tokio::sync::{mpsc, oneshot};
use wire_weaver::{CallContext, Peer, Principal};
use wire_weaver_server::{Access, Authorize, Denied, Pending, Resource, Verdict, from_fn};
use ww_self::Effects;

/// A question for the person at the PC, and where their answer goes.
pub struct Question {
    /// What the person reads.
    pub text: String,
    /// `true` allows the call.
    pub answer: oneshot::Sender<bool>,
}

/// The person at the PC: a destructive call they approved runs for them.
pub const AT_THE_PC: Principal = Principal(1);

// --8<-- [start:hook]
/// The queue's policy: on the network only reads; on this computer anything, but a destructive call waits for the
/// person at the PC, who gets a [Question] on `questions`, and runs for them ([AT_THE_PC]) when they approve.
pub fn policy(
    questions: mpsc::UnboundedSender<Question>,
) -> impl Authorize + Send + Sync + 'static {
    from_fn(move |call: &CallContext, resource: &Resource<'_>| {
        let local = matches!(call.peer, Peer::Unix { .. } | Peer::Local);
        let read = matches!(resource.access, Access::Read | Access::Introspect)
            || (resource.access == Access::Call && resource.effects().is_read());
        if !local {
            return Verdict::from(if read {
                Ok(())
            } else {
                Err(Denied::because("only reads over the network"))
            });
        }
        if !resource.effects().contains(Effects::DESTRUCTIVE) {
            return Verdict::Allow;
        }
        // what the person reads, owned: the resource lives only as long as this check
        let item = resource.item().map_or("?", |step| step.ident);
        let who = match call.peer {
            Peer::Unix { uid, .. } => format!("user {}", uid.0),
            _ => "this process".to_owned(),
        };
        let text = format!("{who} asks to {item}");
        let (answer, answered) = oneshot::channel();
        if questions.send(Question { text, answer }).is_err() {
            return Verdict::Deny(Denied::because("nobody to ask"));
        }
        Verdict::from(Pending::new(async move {
            match answered.await {
                Ok(true) => Verdict::AllowFor(AT_THE_PC),
                _ => Verdict::Deny(Denied::because("the person at the PC said no")),
            }
        }))
    })
}
// --8<-- [end:hook]
