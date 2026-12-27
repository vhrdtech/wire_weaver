//! Tests of the waits of a CAN node's frames (TR-50): read over the node's API, and measured on a busy simulated bus.
#[cfg(test)]
mod busy_bus;
#[cfg(test)]
mod node;
#[cfg(test)]
mod over_the_api;

#[cfg(test)]
fn id_of(priority: wire_weaver::Priority, source: u8, count: u8) -> u32 {
    let id = ww_link::CanId {
        priority,
        head: ww_framer::can::CanHeadBits::default(),
        packed: false,
        destination: 3,
        source,
        count,
    };
    id.to_raw()
}
