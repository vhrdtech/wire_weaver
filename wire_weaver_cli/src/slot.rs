//! What `ww` says when the module in a mount slot was replaced while a command worked with it (SRV-129).

use anyhow::{Error, anyhow};
use wire_weaver_client::{self as client, DynClient, DynResource, StreamError};

use crate::untrusted::escape;

/// `error` of a command on `device`, as one line that names the slot when another module was mounted there meanwhile;
/// any other error as it is.
pub fn explain_changed(error: Error, device: Option<&DynClient>) -> Error {
    let Some(slot) = changed_slot(&error) else {
        return error;
    };
    let name = device.and_then(|device| name_of(device, slot));
    let name = name.unwrap_or_else(|| format!("mount slot {slot:?}"));
    anyhow!(
        "the module in {name} was replaced while the command ran: the request for the old one did nothing"
    )
}

/// The path of the slot whose module was replaced, if that is what `error` or a cause of it says.
fn changed_slot(error: &Error) -> Option<&[u32]> {
    error.chain().find_map(|cause| {
        // a stream shows the error inside it as its own, not as its cause
        let cause = match cause.downcast_ref::<StreamError>() {
            Some(StreamError::Other(inner)) => Some(inner),
            _ => cause.downcast_ref::<client::Error>(),
        };
        match cause {
            Some(client::Error::MountChanged { slot, .. }) => Some(slot.as_slice()),
            _ => None,
        }
    })
}

/// The name of the slot at `path`. `device` names its own slots only: one further in is said to be inside of its slot.
fn name_of(device: &DynClient, path: &[u32]) -> Option<String> {
    let root = DynResource::root(device.device_introspect()?.api_bundle.clone());
    let (len, slot) = (1..=path.len())
        .rev()
        .find_map(|len| Some((len, root.descend(&path[..len]).ok()?)))?;
    let inside = if len < path.len() { "a slot in " } else { "" };
    Some(format!("{inside}`{}`", escape(slot.path())))
}
