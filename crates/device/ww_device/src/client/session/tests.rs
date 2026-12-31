//! Link setup of the firmware client against the real device side, message by message on a clock that stands still. T is
//! the client's token, S an older one.

extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;
use crate::link::{DeviceLink, Transmit as DeviceTransmit};

const T: u64 = 0x5EED_0000_0000_0001;
const S: u64 = 0x5EED_0000_0000_0002;
const NOW: u64 = 5_000_000;

/// A message's kind and payload.
type Message = (u8, Vec<u8>);

fn client() -> Session<(), 1> {
    let device = crate::tests::config();
    let wire = device.user_api_wire.expect("the device has a wire version");
    let mut client = Session::new(LinkConfig::new(device.user_api_version, wire, || T), 256);
    client.start(NOW);
    client
}

fn device() -> DeviceLink<'static> {
    let mut link = DeviceLink::new(crate::tests::config(), 256);
    link.on_transport_up(crate::Instant::from_micros(NOW));
    link
}

/// What the client writes.
fn sent(client: &mut Session<(), 1>) -> Vec<Message> {
    let mut messages = vec![];
    let mut scratch = [0; 256];
    while let Some(step) = client.poll_transmit() {
        if let Transmit::Hello(hello) = step {
            messages.push((Kind::Hello as u8, hello.to_bytes().to_vec()));
        } else if let Some((kind, bytes)) = client.link_message(step, &mut scratch) {
            messages.push((kind, bytes.to_vec()));
        }
    }
    messages
}

/// What the device answers to `messages`, each before it hears the next.
fn answers(device: &mut DeviceLink<'_>, messages: &[Message]) -> Vec<Message> {
    let now = crate::Instant::from_micros(NOW);
    let mut answers = vec![];
    let mut scratch = [0; 256];
    for (kind, message) in messages {
        assert!(device.handle_message(now, *kind, message).is_none());
        while let Some(transmit) = device.poll_transmit(now, &mut scratch) {
            match transmit {
                DeviceTransmit::Hello(hello) => {
                    answers.push((Kind::Hello as u8, hello.to_bytes().to_vec()));
                }
                DeviceTransmit::Message { kind, bytes } => answers.push((kind, bytes.to_vec())),
                DeviceTransmit::NewSession | DeviceTransmit::Flush => {}
            }
        }
    }
    answers
}

fn hear(client: &mut Session<(), 1>, messages: &[Message]) {
    for (kind, message) in messages {
        let event = client.handle(NOW, *kind, message);
        assert!(matches!(event, Ok(Event::Nothing)), "{event:?}");
    }
}

fn kinds(messages: &[Message]) -> Vec<u8> {
    messages.iter().map(|(kind, _)| *kind).collect()
}

fn older_hello() -> Vec<Message> {
    let hello = ww_client_core::host_hello(S).to_bytes().to_vec();
    vec![(Kind::Hello as u8, hello)]
}

#[test]
fn device_hears_hello_t_hello_s_link_setup_t_and_the_client_greets_again() {
    let (mut client, mut device) = (client(), device());
    let mut heard = answers(&mut device, &sent(&mut client));
    heard.extend(answers(&mut device, &older_hello()));
    hear(&mut client, &heard);
    assert!(!client.is_up());

    // the `LinkSetup` that waited to be written was for the session that is gone
    let again = sent(&mut client);
    assert_eq!(kinds(&again), [Kind::Nop as u8, Kind::Hello as u8]);
    hear(&mut client, &answers(&mut device, &again));
    let setup = sent(&mut client);
    assert_eq!(kinds(&setup), [Kind::LinkSetup as u8]);
    hear(&mut client, &answers(&mut device, &setup));
    assert!(client.is_up());
    assert!(device.is_up());
    assert!(client.device().is_some());
}

#[test]
fn client_hears_each_answer_to_hello_t_twice_and_sends_one_link_setup() {
    let (mut client, mut device) = (client(), device());
    let heard = answers(&mut device, &sent(&mut client));
    hear(&mut client, &heard);
    hear(&mut client, &heard);
    let setup = sent(&mut client);
    assert_eq!(kinds(&setup), [Kind::LinkSetup as u8]);
    hear(&mut client, &answers(&mut device, &setup));
    assert!(client.is_up());
    assert!(device.is_up());
}

#[test]
fn device_hears_hello_s_after_every_hello_t_and_the_client_gives_up_at_the_deadline() {
    let (mut client, mut device) = (client(), device());
    let mut hellos = 0;
    for _ in 0..50 {
        let messages = sent(&mut client);
        if messages.is_empty() {
            break;
        }
        hellos += kinds(&messages)
            .iter()
            .filter(|kind| **kind == Kind::Hello as u8)
            .count();
        let mut heard = answers(&mut device, &messages);
        heard.extend(answers(&mut device, &older_hello()));
        hear(&mut client, &heard);
    }
    assert_eq!(hellos, 6, "the first greeting and five more");
    assert!(!client.is_up());
    let timed_out = client.handle_timeout(NOW + 1_000_000);
    assert!(matches!(timed_out, Err(Failure::Timeout)), "{timed_out:?}");
}
