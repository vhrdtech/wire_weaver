use ww_client_core::{SetupTimeout, Timed, Transmit, host_hello};
use ww_link::{DisconnectReason, Kind, Message, Role, WireVersion};

use crate::pair::{
    MS, Pair, SETUP_TIMEOUT, TOKEN, WINDOW, data, device_hello, device_info, device_info_of, hello,
};

const HELLO: [Transmit; 4] = [
    Transmit::Nop,
    Transmit::Flush,
    Transmit::Hello(host_hello(TOKEN)),
    Transmit::Flush,
];

#[test]
fn link_setup_then_pings() {
    let mut p = Pair::new();
    assert_eq!(p.next_timeout_in(), None);
    p.start();
    assert_eq!(p.sent(), HELLO);
    assert_eq!(p.next_timeout_in(), Some(50 * MS));

    assert_eq!(p.receive(&hello()), "Alive");
    assert_eq!(p.receive(&device_info()), "DeviceInfo");
    assert_eq!(
        p.sent(),
        [Transmit::LinkSetup { token: TOKEN }, Transmit::Flush]
    );
    assert_eq!(p.next_timeout_in(), Some(SETUP_TIMEOUT), "until LinkReady");
    assert!(!p.rx.is_up());
    assert_eq!(p.receive(&Message::LinkReady { token: TOKEN }), "LinkReady");
    assert_eq!(p.sent(), []);

    assert_eq!(p.next_timeout_in(), Some(3000 * MS));
    p.wait(3000 * MS);
    assert_eq!(p.timeout(), Ok(Timed::Ping));
    assert_eq!(p.sent(), [Transmit::Ping, Transmit::Flush]);
    assert_eq!(p.next_timeout_in(), Some(3000 * MS));
}

#[test]
fn hello_is_repeated_until_the_deadline() {
    let mut p = Pair::new();
    p.start();
    let mut waits = vec![];
    let mut late = vec![];
    let result = loop {
        p.sent();
        let wait = p.next_timeout_in().expect("the hello has a deadline");
        waits.push(wait / MS);
        p.wait(wait);
        match p.timeout() {
            Ok(Timed::HelloAgain { late: waited }) => late.extend(waited),
            other => break other,
        }
        assert_eq!(p.sent(), HELLO);
    };
    assert_eq!(result, Err(SetupTimeout));
    assert_eq!(waits, [50, 100, 200, 250, 250, 150]);
    assert_eq!(waits.iter().sum::<u32>() * MS, SETUP_TIMEOUT);
    assert!(late.is_empty(), "a second is over at the deadline only");
    assert_eq!((p.sent(), p.next_timeout_in()), (vec![], None));
}

#[test]
fn late_device_is_reported_once() {
    let mut p = Pair::new();
    p.tx.start(p.now, TOKEN, 10_000 * MS);
    let mut late = vec![];
    for _ in 0..5 {
        p.wait(p.next_timeout_in().expect("the hello has a deadline"));
        match p.timeout() {
            Ok(Timed::HelloAgain { late: waited }) => late.extend(waited),
            other => panic!("the deadline is not over: {other:?}"),
        }
    }
    assert_eq!(late, [1500 * MS]);
}

#[test]
fn messages_of_an_earlier_session_are_dropped() {
    let mut p = Pair::new();
    p.start();
    for (message, dropped) in [
        (data(&[1]), "dropped Data2 of an earlier session"),
        (
            Message::LinkReady { token: TOKEN },
            "dropped LinkReady of an earlier session",
        ),
        (device_info(), "dropped DeviceInfo of an earlier session"),
        (
            Message::Hello(device_hello(1)),
            "dropped Hello of an earlier session",
        ),
        (hello(), "Alive"),
        (
            device_info_of(1, "test", None),
            "dropped DeviceInfo of an earlier session",
        ),
        (
            Message::LinkReady { token: 1 },
            "dropped LinkReady of an earlier session",
        ),
        (
            Message::LinkReady { token: TOKEN },
            "dropped unexpected LinkReady",
        ),
        (data(&[1]), "dropped unexpected Data2"),
        (hello(), "dropped Hello answering a repeated hello"),
        (device_info(), "DeviceInfo"),
        (
            device_info(),
            "dropped DeviceInfo answering a repeated hello",
        ),
        (Message::LinkReady { token: TOKEN }, "LinkReady"),
        (hello(), "dropped Hello answering a repeated hello"),
        (data(&[1]), "Data([1])"),
    ] {
        assert_eq!(p.receive(&message), dropped, "{message:?}");
    }
}

#[test]
fn incompatible_devices_are_named() {
    let start = || {
        let mut p = Pair::new();
        p.start();
        p
    };

    let mut other = device_hello(TOKEN);
    other.generations.shrink_wrap += 1;
    let generation = start().receive(&Message::Hello(other));
    assert!(
        generation.starts_with("Generation(Mismatch { layer: ShrinkWrap"),
        "{generation}"
    );

    // a device from before the hello took the first 8 bytes of it for its token
    let echoed = host_hello(TOKEN).to_bytes();
    let echoed = u64::from_le_bytes(echoed[..8].try_into().expect("8 bytes"));
    let before = start().receive(&device_info_of(echoed, "test", None));
    assert!(before.starts_with("BeforeHello("), "{before}");

    for (api, wire, refused) in [
        ("other", Some(WireVersion::new(1, 0)), true),
        ("test", Some(WireVersion::new(2, 0)), true),
        ("test", None, true),
        ("test", Some(WireVersion::new(1, 9)), false),
    ] {
        let mut p = start();
        p.receive(&hello());
        let answer = p.receive(&device_info_of(TOKEN, api, wire));
        let is_refused = answer.starts_with("Incompatible");
        assert_eq!(is_refused, refused, "{api} on {wire:?}: {answer}");
    }

    assert_eq!(
        start().receive_bytes(Kind::Hello as u8, b"WWD"),
        "UnknownFormat(Hello)"
    );
}

#[test]
fn malformed_messages_are_tolerated_ten_times() {
    let mut p = Pair::connected();
    for _ in 0..10 {
        let answer = p.receive_bytes(Kind::DeviceLoopback as u8, &[1]);
        assert!(answer.starts_with("dropped malformed"), "{answer}");
    }
    assert_eq!(
        p.receive_bytes(Kind::DeviceLoopback as u8, &[1]),
        "Malformed(Malformed(DeviceLoopback))"
    );
}

#[test]
fn silent_device_is_lost_after_ten_seconds() {
    let mut p = Pair::connected();
    p.wait(9_999 * MS);
    assert!(!p.rx.is_peer_lost(p.now));
    assert_eq!(p.receive(&Message::DevicePing), "Alive");
    p.wait(1);
    // another host's message is no sign of the device
    assert_eq!(p.receive(&Message::Ping), "dropped a message from a host");
    assert_eq!(p.rx.last_rx_ago(p.now), 1);
    p.wait(10_000 * MS);
    assert!(p.rx.is_peer_lost(p.now));
}

#[test]
fn a_device_lost_before_it_is_ready_ends_link_setup() {
    let mut p = Pair::new();
    p.start();
    p.wait(50 * MS);
    p.sent();
    assert_eq!(p.receive(&hello()), "Alive");
    assert_eq!(p.receive(&device_info()), "DeviceInfo");
    p.sent();
    let left = SETUP_TIMEOUT - 50 * MS;
    assert_eq!(
        p.next_timeout_in(),
        Some(left),
        "one deadline for all of it"
    );
    p.wait(left);
    assert_eq!(p.timeout(), Err(SetupTimeout));
    assert_eq!(p.next_timeout_in(), None);
}

#[test]
fn the_peer_timeout_is_a_setting_that_outlives_a_link() {
    let mut p = Pair::connected();
    p.rx.set_peer_timeout(None);
    p.wait(3_600_000 * MS);
    assert!(p.rx.poll_timeout().is_none() && !p.rx.is_peer_lost(p.now));
    p.rx.stop();
    p.rx.restore(p.now, 1, 0);
    assert_eq!(p.rx.peer_timeout(), None);
    p.rx.start(p.now, 2);
    assert_eq!(p.rx.peer_timeout(), None);
}

#[test]
fn written_messages_share_a_frame_until_the_window_ends() {
    let mut p = Pair::connected();
    p.tx.written(p.now);
    assert_eq!((p.sent(), p.next_timeout_in()), (vec![], Some(WINDOW)));
    p.wait(200);
    p.tx.written(p.now);
    assert_eq!(p.next_timeout_in(), Some(WINDOW - 200));
    p.wait(300);
    assert_eq!(p.timeout(), Ok(Timed::Flushed));
    assert_eq!(p.sent(), [Transmit::Flush]);
    assert_eq!(p.next_timeout_in(), Some(3000 * MS), "the ping is put off");

    // the caller's timer is late: the next message takes the frame along
    p.tx.written(p.now);
    p.wait(WINDOW);
    p.tx.written(p.now);
    assert_eq!(p.sent(), [Transmit::Flush]);
    assert!(!p.tx.is_unflushed());
}

#[test]
fn held_messages_wait_for_their_flush() {
    let mut p = Pair::connected();
    p.tx.hold();
    assert_eq!(p.next_timeout_in(), Some(3000 * MS), "nothing is written");
    p.tx.written(p.now);
    p.tx.hold();
    assert_eq!(p.next_timeout_in(), Some(MS));
    p.tx.flush(p.now);
    assert_eq!(p.sent(), [Transmit::Flush]);
    p.tx.written(p.now);
    assert_eq!(p.next_timeout_in(), Some(WINDOW), "held no more");
}

#[test]
fn disconnect_from_either_side() {
    let mut p = Pair::connected();
    p.tx.written(p.now);
    p.tx.disconnect(DisconnectReason::RequestByUser);
    assert_eq!(
        p.sent(),
        [
            Transmit::Disconnect(DisconnectReason::RequestByUser),
            Transmit::Flush
        ]
    );
    assert_eq!(p.next_timeout_in(), None);

    let from_device = |reason| Message::Disconnect {
        from: Role::Device,
        reason,
    };
    let mut p = Pair::connected();
    assert_eq!(
        p.receive(&from_device(DisconnectReason::RequestByUser)),
        "Disconnected(RequestByUser)"
    );
    p.rx.stop();
    p.tx.stop();
    assert_eq!(
        p.receive(&Message::DevicePing),
        "dropped a message while there is no link"
    );
    assert_eq!((p.sent(), p.next_timeout_in()), (vec![], None));

    // before the link is up only a refusal counts
    let mut p = Pair::new();
    p.start();
    p.receive(&hello());
    let early = p.receive(&from_device(DisconnectReason::RequestByUser));
    assert!(early.starts_with("dropped Disconnect"), "{early}");
    assert_eq!(
        p.receive(&from_device(DisconnectReason::IncompatibleVersion)),
        "Disconnected(IncompatibleVersion)"
    );
}

#[test]
fn paused_link_goes_on() {
    let mut p = Pair::connected();
    p.wait(1000 * MS);
    assert!(p.tx.pause(p.now));
    assert_eq!((p.sent(), p.next_timeout_in()), (vec![], None));
    assert_eq!(p.tx.ping_in(), 2000 * MS);
    p.wait(5000 * MS);
    assert!(p.tx.resume(p.now));
    assert_eq!(p.next_timeout_in(), Some(2000 * MS));

    p.tx.written(p.now);
    assert!(p.tx.pause(p.now));
    assert_eq!(p.sent(), [Transmit::Flush], "nothing stays behind");
    assert_eq!(p.tx.ping_in(), 3000 * MS);
    assert!(!p.tx.pause(p.now));
}

/// Another host session's token, as an older hello has it.
const OLDER: u64 = 1;

/// Link setup up to this side's `LinkSetup`.
fn waiting_for_link_ready() -> Pair {
    let mut p = Pair::new();
    p.start();
    p.sent();
    answer_greeting(&mut p);
    p
}

/// The device answers the hello, and `LinkSetup` goes out.
fn answer_greeting(p: &mut Pair) {
    assert_eq!(p.receive(&hello()), "Alive");
    assert_eq!(p.receive(&device_info()), "DeviceInfo");
    assert_eq!(
        p.sent(),
        [Transmit::LinkSetup { token: TOKEN }, Transmit::Flush]
    );
}

/// The device took an older hello: its `DeviceInfo` has that one's token.
fn older_info(token: u64) -> Message<'static> {
    device_info_of(token, "test", None)
}

#[test]
fn own_hello_then_older_hello_then_link_setup_greets_again_and_connects() {
    let mut p = waiting_for_link_ready();
    assert_eq!(
        p.receive(&Message::Hello(device_hello(OLDER))),
        "dropped unexpected hello"
    );
    assert_eq!(p.receive(&older_info(OLDER)), "SessionRestarted");
    assert_eq!(p.sent(), HELLO);
    assert_eq!(
        p.receive(&Message::LinkReady { token: OLDER }),
        "dropped LinkReady of an earlier session"
    );

    // that hello is repeated like the first one
    assert_eq!(p.next_timeout_in(), Some(50 * MS));
    p.wait(50 * MS);
    assert_eq!(p.timeout(), Ok(Timed::HelloAgain { late: None }));
    assert_eq!(p.sent(), HELLO);

    answer_greeting(&mut p);
    assert_eq!(p.receive(&Message::LinkReady { token: TOKEN }), "LinkReady");
    assert!(p.rx.is_up());
    assert_eq!(p.sent(), []);
}

#[test]
fn own_device_info_again_after_link_setup_sends_nothing() {
    let mut p = waiting_for_link_ready();
    for _ in 0..100 {
        assert_eq!(
            p.receive(&hello()),
            "dropped Hello answering a repeated hello"
        );
        assert_eq!(
            p.receive(&device_info()),
            "dropped DeviceInfo answering a repeated hello"
        );
    }
    assert_eq!(p.sent(), []);
    assert_eq!(p.next_timeout_in(), Some(SETUP_TIMEOUT));
    assert_eq!(p.receive(&Message::LinkReady { token: TOKEN }), "LinkReady");
}

#[test]
fn two_older_device_infos_in_a_row_greet_again_once() {
    let mut p = waiting_for_link_ready();
    assert_eq!(p.receive(&older_info(OLDER)), "SessionRestarted");
    assert_eq!(p.sent(), HELLO);
    assert_eq!(
        p.receive(&older_info(OLDER + 1)),
        "dropped DeviceInfo of an earlier session"
    );
    assert_eq!(p.sent(), []);
    answer_greeting(&mut p);
    assert_eq!(p.receive(&Message::LinkReady { token: TOKEN }), "LinkReady");
}

#[test]
fn older_device_info_after_each_of_two_link_setups_greets_again_twice() {
    let mut p = waiting_for_link_ready();
    for older in [OLDER, OLDER + 1] {
        assert_eq!(p.receive(&older_info(older)), "SessionRestarted");
        assert_eq!(p.sent(), HELLO);
        answer_greeting(&mut p);
    }
    assert_eq!(p.receive(&Message::LinkReady { token: TOKEN }), "LinkReady");
}

#[test]
fn older_device_info_after_every_link_setup_greets_again_five_times_until_the_deadline() {
    let mut p = waiting_for_link_ready();
    for _ in 0..5 {
        p.wait(10 * MS);
        assert_eq!(p.receive(&older_info(OLDER)), "SessionRestarted");
        assert_eq!(p.sent(), HELLO);
        answer_greeting(&mut p);
    }
    assert_eq!(
        p.receive(&older_info(OLDER)),
        "dropped unexpected DeviceInfo"
    );
    assert_eq!(p.sent(), []);
    let left = SETUP_TIMEOUT - 50 * MS;
    assert_eq!(p.next_timeout_in(), Some(left), "the first hello's");
    p.wait(left);
    assert_eq!(p.timeout(), Err(SetupTimeout));

    // the next connection counts from the start
    p.start();
    p.sent();
    answer_greeting(&mut p);
    assert_eq!(p.receive(&older_info(OLDER)), "SessionRestarted");
}

#[test]
fn older_device_info_right_before_the_deadline_does_not_put_it_off() {
    let mut p = waiting_for_link_ready();
    p.wait(SETUP_TIMEOUT - 20 * MS);
    assert_eq!(p.receive(&older_info(OLDER)), "SessionRestarted");
    assert_eq!(p.sent(), HELLO);
    assert_eq!(p.next_timeout_in(), Some(20 * MS));
    p.wait(20 * MS);
    assert_eq!(p.timeout(), Err(SetupTimeout));
}

#[test]
fn older_device_info_after_link_ready_is_dropped() {
    let mut p = Pair::connected();
    assert_eq!(
        p.receive(&older_info(OLDER)),
        "dropped unexpected DeviceInfo"
    );
    assert!(p.rx.is_up());
    assert_eq!(p.sent(), []);
}
