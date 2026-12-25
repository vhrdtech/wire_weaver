use ww_device::uart::{BlockingUartSink, BlockingWrite};

use super::*;

/// Three media, the first host with a hold on the motor.
fn three_servers() -> [Device<NoTimed>; 3] {
    let holds = new_holds();
    let clock = HandClock::new();
    let mut devices = std::array::from_fn(|_| {
        let wire = SharedWire::default();
        let server = bare_server(&wire, &clock).with_lifecycle(holds);
        Device::new(server, Board::new(holds.gate()), wire, clock.clone()).on_the_medium()
    });
    devices[0].connect(1);
    devices[0].take(1, MOTOR_AT, A, "bench").granted();
    devices
}

impl<Q: TimedRequests> Device<Q> {
    fn ready(&mut self) -> ww_device::Ready {
        match poll_once(self.server.wait()) {
            Poll::Ready(ready) => ready,
            Poll::Pending => panic!("something is ready"),
        }
    }

    /// Handles what is ready, the clock running by `ms` between two polls: how long it took.
    fn handle_slowly(&mut self, ms: u64) -> u64 {
        let start = self.clock.0.get();
        let ready = self.ready();
        let clock = self.clock.clone();
        finish(self.server.handle(ready, &mut self.board), || {
            clock.advance(ms)
        });
        self.clock.0.get() - start
    }
}

/// The host stops reading while the device writes to it.
#[test]
fn a_stuck_write_does_not_hold_off_the_safe_state() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.wire.borrow_mut().stuck = true;
    device.push_request(1, &plain(99, SPEED, PlainKind::Read));
    assert_eq!(device.handle_slowly(10), 500, "the time of the hold");
    assert_eq!(device.board.writes(), MOTOR_LOST);
    assert!(
        !device.server.link().is_transport_up(),
        "a part of a message is out"
    );
}

/// An event outside of a request, sent by a task of the firmware.
#[test]
fn a_stuck_event_ends_when_the_hold_does() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.wire.borrow_mut().stuck = true;
    let clock = device.clock.clone();
    let event = [1, 2, 3];
    let sent = finish(device.server.send(&event), || clock.advance(10));
    sent.expect_err("it was given up");
    assert_eq!(clock.0.get(), 1500);
    device.run();
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

/// A host that is slow, with a hold that lives on.
#[test]
fn a_slow_write_goes_on_while_nothing_needs_the_server() {
    let mut device = device();
    device.connect(1);
    device.take(1, OUTPUT_AT, A, "bench").granted();
    device.wire.borrow_mut().stuck = true;
    device.push_request(1, &plain(99, SPEED, PlainKind::Read));
    let ready = device.ready();
    let (clock, wire) = (device.clock.clone(), device.wire.clone());
    finish(device.server.handle(ready, &mut device.board), || {
        clock.advance(10);
        if clock.0.get() == 2500 {
            wire.borrow_mut().stuck = false;
        }
    });
    device.answer(1, 99).ran();
    assert!(device.server.link().is_transport_up());
}

/// Another program gave a sign of life meanwhile, on another server.
#[test]
fn a_write_is_not_given_up_for_a_hold_that_lives_on() {
    let [mut holder, mut other, _] = three_servers();
    other.connect(1);
    other.wire.borrow_mut().stuck = true;
    other.push_request(1, &plain(99, SPEED, PlainKind::Read));
    let ready = other.ready();
    let (clock, wire) = (other.clock.clone(), other.wire.clone());
    finish(other.server.handle(ready, &mut other.board), || {
        clock.advance(50);
        holder.feed(1, MOTOR_AT, A);
        if clock.0.get() == 4000 {
            wire.borrow_mut().stuck = false;
        }
    });
    other.answer(1, 99).ran();
    assert!(holder.board.writes().is_empty());
}

/// All that is sent may delay an action by 100 ms, on top of the time its steps wait.
#[test]
fn a_stuck_write_does_not_hold_off_the_next_step() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.steps.push_back(Step::Again(Millis::new(5)));
    device.advance(500);
    assert_eq!(device.board.writes(), MOTOR_LOST[..1]);
    device.wire.borrow_mut().stuck = true;
    device.push_request(2, &plain(99, LED, PlainKind::Read));
    assert_eq!(device.handle_slowly(1), 105);
    assert_eq!(device.board.writes(), MOTOR_LOST[1..]);
}

/// The answer to a request that was dropped comes after the first values.
#[test]
fn a_stuck_host_does_not_hold_up_a_device_that_goes_down() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = timed_server(&wire, &clock, holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    let on = write(0, VOLTAGE, 9);
    let on = Request::from_ww_bytes(&on).unwrap().kind;
    let start = device.clock.0.get();
    device.push_request(1, &at(101, start + 5000, VOLTAGE, &on));
    device.run();
    device.wire.borrow_mut().stuck = true;
    device.board.steps.push_back(Step::Again(Millis::new(5)));
    device.go_down(GoingDown::Reboot);
    assert_eq!(
        device.board.writes(),
        [&MOTOR_LOST[..], &["set [1, 0, 0]=0"][..]].concat()
    );
    let took = device.clock.0.get() - start;
    assert!(took <= 110, "{took} ms");
}

/// A handler that waits is never stopped: another server ends the hold.
#[test]
fn another_server_acts_while_the_holders_is_in_a_handler() {
    let [mut holder, mut other, _] = three_servers();
    holder.board.waits = true;
    holder.push_request(1, &plain(99, SPEED, PlainKind::Read));
    let ready = holder.ready();
    let mut handle = pin!(holder.server.handle(ready, &mut holder.board));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(handle.as_mut().poll(&mut cx).is_pending());
    other.advance(599);
    assert!(
        other.board.take_log().is_empty(),
        "the holder's server has its chance first"
    );
    other.advance(1);
    assert_eq!(other.board.writes(), MOTOR_LOST);
}

#[test]
fn of_two_servers_that_wake_at_once_one_acts() {
    let [_holder, mut y, mut z] = three_servers();
    y.clock.advance(600);
    let (at_y, at_z) = (y.ready(), z.ready());
    finish(y.server.handle(at_y, &mut y.board), || ());
    finish(z.server.handle(at_z, &mut z.board), || ());
    z.run();
    y.run();
    assert_eq!(y.board.writes(), [&[""; 0][..], &MOTOR_LOST[..]].concat());
    assert_eq!(z.board.writes(), Vec::<String>::new());
}

/// Its server went on to something that waits, between two steps.
#[test]
fn another_server_goes_on_with_an_action() {
    let [mut holder, mut other, _] = three_servers();
    holder.board.steps.push_back(Step::Again(Millis::new(20)));
    holder.advance(500);
    assert_eq!(holder.board.writes(), MOTOR_LOST[..1]);
    other.advance(119);
    assert!(other.board.take_log().is_empty());
    other.advance(1);
    assert_eq!(other.board.writes(), MOTOR_LOST[1..]);
    holder.run();
    assert_eq!(holder.board.writes(), Vec::<String>::new());
}

/// The holder's server is gone, two others are left: the parent waits for its child.
#[test]
fn two_servers_keep_the_order_for_one_that_is_gone() {
    let [holder, mut y, mut z] = three_servers();
    y.advance(500);
    drop(holder);
    // y is inside the handler that switches the bridge off
    y.board.waits = true;
    let ready = y.ready();
    {
        let mut handle = pin!(y.server.handle(ready, &mut y.board));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(handle.as_mut().poll(&mut cx).is_pending());
        for _ in 0..5 {
            z.advance(100);
        }
        assert!(z.board.take_log().is_empty(), "the bridge is not off yet");
        finish(handle, || ());
    }
    y.run();
    assert_eq!(y.board.writes(), MOTOR_LOST);
}

/// Notes how long it may block.
struct LimitedSink(Rc<RefCell<Vec<Option<Instant>>>>);

impl blocking::PacketSink for LimitedSink {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, _packet: &[u8]) -> Result<(), ()> {
        Ok(())
    }
}

impl blocking::LimitWait for LimitedSink {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.0.borrow_mut().push(until);
    }
}

#[test]
fn a_blocking_medium_knows_how_long_it_may_wait() {
    let holds = new_holds();
    let mut board = Board::new(holds.gate());
    let limits = Rc::new(RefCell::new(vec![]));
    let mut server = blocking::Server::new(
        config(),
        LimitedSink(limits.clone()),
        leak([0; 64]),
        leak([0; 576]),
        leak([0; 512]),
        leak([0; 512]),
    )
    .with_lifecycle(holds);
    server.on_transport_up(Instant::from_millis(100));
    let hello = Hello::new(Role::Host, ww_client_server::GENERATION, 5);
    let setup = LinkSetup {
        host_user_version: lifecycle_api::BENCH_FULL_GID,
        host_max_message_len: 512,
        token: 5,
        client_meta: None,
        host_user_wire: Some(lifecycle_api::BENCH_WIRE_VERSION),
        host_model_wire: None,
    };
    let mut send = |ms, message: &Message<'_>, board: &mut Board| {
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        let now = Instant::from_millis(ms);
        server.on_message(now, kind, payload, board);
        // what it sends waits for the accumulation window
        server.poll(now + std::time::Duration::from_millis(5));
        server.poll_timed(now, board);
        limits.borrow_mut().drain(..).next_back()
    };
    send(100, &Message::Hello(hello), &mut board);
    let limit = send(100, &Message::LinkSetup(setup), &mut board);
    assert_eq!(limit, Some(None), "no hold: as long as it likes");
    let request = |bytes| Message::Data { channel: 0, bytes };
    let taken = hold(1, MOTOR_AT, &take(A, "bench"));
    assert_eq!(
        send(100, &request(&taken), &mut board),
        Some(Some(Instant::from_millis(600)))
    );
    board.steps.push_back(Step::Again(Millis::new(50)));
    let ended = hold(
        2,
        MOTOR_AT,
        &HoldOp::End {
            token: HoldToken::from_random(A),
            how: HoldEnd::Lost,
        },
    );
    assert_eq!(
        send(200, &request(&ended), &mut board),
        Some(Some(Instant::from_millis(350)))
    );
}

/// The host of a blocking driver: once it is stuck it takes a packet every 40 ms, and a write that waits longer than
/// its limit fails.
#[derive(Clone)]
struct SlowHost {
    clock: HandClock,
    is_stuck: Rc<Cell<bool>>,
    until: Option<Instant>,
}

impl SlowHost {
    fn write(&self) -> Result<(), ()> {
        if !self.is_stuck.get() {
            return Ok(());
        }
        let until = self.until.expect("a write that waits has a limit");
        for _ in 0..40 {
            if Instant::from_millis(self.clock.0.get()) >= until {
                return Err(());
            }
            self.clock.advance(1);
        }
        Ok(())
    }
}

impl blocking::PacketSink for SlowHost {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, _packet: &[u8]) -> Result<(), ()> {
        self.write()
    }
}

impl BlockingWrite for SlowHost {
    type Error = ();

    fn write_all(&mut self, _bytes: &[u8]) -> Result<(), ()> {
        self.write()
    }
}

impl blocking::LimitWait for SlowHost {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.until = until;
    }
}

/// The host stops reading while a program holds the motor: the time of the safe state.
fn lost_behind<P: blocking::PacketSink + blocking::LimitWait>(sink: P, host: &SlowHost) -> u64 {
    let holds = new_holds();
    let mut board = Board::new(holds.gate());
    let mut server = blocking::Server::new(
        config(),
        sink,
        leak([0; 64]),
        leak([0; 576]),
        leak([0; 512]),
        leak([0; 512]),
    )
    .with_lifecycle(holds);
    let now = || Instant::from_millis(host.clock.0.get());
    server.on_transport_up(now());
    let setup = LinkSetup {
        host_user_version: lifecycle_api::BENCH_FULL_GID,
        host_max_message_len: 512,
        token: 5,
        client_meta: None,
        host_user_wire: Some(lifecycle_api::BENCH_WIRE_VERSION),
        host_model_wire: None,
    };
    let taken = hold(1, MOTOR_AT, &take(A, "bench"));
    let echo = [0xA5; 400];
    let data = |bytes| Message::Data { channel: 0, bytes };
    let start = host.clock.0.get();
    for message in [
        Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, 5)),
        Message::LinkSetup(setup),
        data(&taken),
        Message::Loopback {
            repeat: 1,
            seq: 0,
            data: &echo,
        },
    ] {
        // only the last answer meets a host that no longer reads
        host.is_stuck
            .set(matches!(message, Message::Loopback { .. }));
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        server.on_message(now(), kind, payload, &mut board);
        server.poll(now() + std::time::Duration::from_millis(5));
        server.poll_timed(now(), &mut board);
    }
    while !board.log.iter().any(|line| line.starts_with("set")) {
        host.clock.advance(1);
        server.poll(now());
        server.poll_timed(now(), &mut board);
    }
    assert_eq!(board.writes(), MOTOR_LOST);
    host.clock.0.get() - start
}

/// A blocking driver that waits for its host gives up in time for the safe state, also under a sink of this crate. A
/// long message goes out in many packets, each of which the host takes in time: the limit is for all of them.
#[test]
fn a_blocking_driver_that_waits_does_not_hold_off_the_safe_state() {
    let host = || SlowHost {
        clock: HandClock::new(),
        is_stuck: Rc::default(),
        until: None,
    };
    let packets = host();
    assert_eq!(lost_behind(packets.clone(), &packets), 500);
    let line = host();
    let sink = BlockingUartSink::new(line.clone());
    assert_eq!(lost_behind(sink, &line), 500);
}

/// The other server sleeps since before the hold was taken, its own medium has nobody.
#[test]
fn a_sleeping_server_learns_of_a_hold_taken_later() {
    for medium_up in [false, true] {
        let holds = new_holds();
        let clock = HandClock::new();
        let new = || {
            let wire = SharedWire::default();
            let server = bare_server(&wire, &clock).with_lifecycle(holds);
            Device::new(server, Board::new(holds.gate()), wire, clock.clone())
        };
        let mut holder = new().on_the_medium();
        let mut other = new();
        if medium_up {
            other = other.on_the_medium();
        }
        holder.connect(1);
        let mut asleep = pin!(other.server.wait());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(asleep.as_mut().poll(&mut cx).is_pending());
        holder.take(1, MOTOR_AT, A, "bench").granted();
        // the holder's server is in a handler that doesn't return
        for _ in 0..600 {
            clock.advance(100);
            if asleep.as_mut().poll(&mut cx).is_ready() {
                break;
            }
        }
        let after = clock.0.get();
        assert!(after <= 1600, "up {medium_up}: asleep until {after} ms");
    }
}

/// A write that is only slow, 30 ms, while a level acts.
#[test]
fn a_slow_write_during_the_steps_keeps_the_link() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.steps.push_back(Step::Again(Millis::new(90)));
    device.advance(500);
    device.wire.borrow_mut().stuck = true;
    device.push_request(2, &plain(99, LED, PlainKind::Read));
    let ready = device.ready();
    let (clock, wire) = (device.clock.clone(), device.wire.clone());
    let end = clock.0.get() + 30;
    finish(device.server.handle(ready, &mut device.board), || {
        clock.advance(1);
        if clock.0.get() >= end {
            wire.borrow_mut().stuck = false;
        }
    });
    assert!(device.server.link().is_transport_up());
}

/// A sign of life is in the queue while a write of 40 ms goes over the end of the time.
#[test]
fn a_sign_that_arrived_counts_after_a_slow_write() {
    let mut device = device();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.advance(480);
    device.wire.borrow_mut().stuck = true;
    device.push_request(1, &plain(99, SPEED, PlainKind::Read));
    device.push_request(1, &hold(100, MOTOR_AT, &feed(A)));
    let ready = device.ready();
    let (clock, wire) = (device.clock.clone(), device.wire.clone());
    let end = clock.0.get() + 40;
    finish(device.server.handle(ready, &mut device.board), || {
        clock.advance(1);
        if clock.0.get() >= end {
            wire.borrow_mut().stuck = false;
        }
    });
    device.run();
    assert_eq!(device.board.writes(), Vec::<String>::new());
}

/// Messages of 40 ms each while a level acts: the first two go out, the others are dropped, and the link stays.
#[test]
fn messages_over_the_time_of_an_action_are_dropped() {
    let mut device = device();
    device.connect(1);
    device.connect(2);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.steps.push_back(Step::Again(Millis::new(1)));
    device.advance(500);
    let (clock, wire) = (device.clock.clone(), device.wire.clone());
    let (mut sent, start) = (vec![], clock.0.get());
    for _ in 0..4 {
        wire.borrow_mut().stuck = true;
        let end = clock.0.get() + 40;
        sent.push(finish(device.server.send(&[1, 2, 3]), || {
            clock.advance(1);
            if clock.0.get() >= end {
                wire.borrow_mut().stuck = false;
            }
        }));
    }
    let late = Err(ww_device::SendError::NoTime);
    assert_eq!(sent, [Ok(()), Ok(()), late, late]);
    assert_eq!(clock.0.get() - start, 80);
    assert!(device.server.link().is_transport_up());
    device.run();
    assert_eq!(device.board.writes(), MOTOR_LOST);
}

/// A server that sleeps sees the end of a hold in time to go on with its action.
#[test]
fn a_sleeping_server_learns_of_an_action_that_waits() {
    let [mut holder, other, _] = three_servers();
    let Device {
        mut server,
        mut board,
        clock,
        ..
    } = other;
    let mut cx = Context::from_waker(Waker::noop());
    holder.board.steps.push_back(Step::Again(Millis::new(20)));
    let ready = {
        let mut asleep = pin!(server.wait());
        assert!(asleep.as_mut().poll(&mut cx).is_pending());
        // its server doesn't come back after the first step
        let (token, how) = (HoldToken::from_random(A), HoldEnd::Lost);
        holder.push_request(1, &hold(100, MOTOR_AT, &HoldOp::End { token, how }));
        holder.run();
        asleep.as_mut().poll(&mut cx)
    };
    let Poll::Ready(mut ready) = ready else {
        panic!("it was woken");
    };
    let start = clock.0.get();
    loop {
        finish(server.handle(ready, &mut board), || ());
        if !board.writes().is_empty() {
            break;
        }
        let clock = clock.clone();
        ready = finish(server.wait(), || clock.advance(1));
    }
    assert_eq!(clock.0.get() - start, 120);
}
