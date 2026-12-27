//! A PC on several CAN buses as one ([CanBus::redundant], TR-49): the buses break, and the adapters hand frames over
//! late.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use tokio::sync::watch;

use super::redundant::{Break, redundant, run_device};
use super::*;
use crate::can::redundant::{ChannelHealth, channels_of, has_channel};

/// What an adapter does to the frames of its channel.
#[derive(Copy, Clone, Debug, Default)]
struct Gate {
    /// Frames to send stay in it
    holds_sends: bool,
    /// Received ones do
    holds_receives: bool,
    /// It takes no frame back
    refuses: bool,
    /// How late received frames come
    delay: Duration,
    /// It was unplugged
    is_gone: bool,
}

/// An adapter between the host and its controller on a simulated bus.
struct Adapter {
    inner: SimInterface,
    gate: watch::Receiver<Gate>,
    held: Mutex<Vec<CanFrame>>,
    /// Received frames that are late, and when they come
    late: Mutex<VecDeque<(Instant, CanFrame)>>,
}

impl Adapter {
    fn new(node: &Node, gate: watch::Receiver<Gate>) -> Self {
        Adapter {
            inner: SimInterface::new(node.clone(), false),
            gate,
            held: Mutex::default(),
            late: Mutex::default(),
        }
    }

    /// Waits until the gate is as `is_open` wants it, or fails once the adapter is gone.
    async fn wait(&self, is_open: impl Fn(&Gate) -> bool) -> std::io::Result<()> {
        let mut gate = self.gate.clone();
        let state = gate.wait_for(|gate| gate.is_gone || is_open(gate)).await;
        match state.map(|gate| gate.is_gone) {
            Ok(true) => Err(std::io::Error::other("unplugged")),
            Ok(false) => Ok(()),
            // the test is over and dropped the other end
            Err(_closed) => std::future::pending().await,
        }
    }

    fn held(&self) -> Vec<CanFrame> {
        std::mem::take(&mut *self.held.lock().unwrap())
    }
}

impl CanInterface for Adapter {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        self.wait(|_| true).await?;
        self.held.lock().unwrap().push(*frame);
        Ok(())
    }

    async fn settled(&self) -> std::io::Result<()> {
        self.wait(|gate| !gate.holds_sends).await?;
        for frame in self.held() {
            CanInterface::send(&self.inner, &frame).await?;
        }
        CanInterface::settled(&self.inner).await
    }

    async fn take_back(&self) -> std::io::Result<TakeBack> {
        self.wait(|_| true).await?;
        if self.gate.borrow().refuses {
            return Err(std::io::Error::other("busy"));
        }
        let held = self.held();
        let inner = CanInterface::take_back(&self.inner).await?;
        Ok(if held.is_empty() {
            inner
        } else {
            TakeBack::Dropped
        })
    }

    async fn check_take_back(&self) -> std::io::Result<()> {
        CanInterface::check_take_back(&self.inner).await
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        self.wait(|gate| !gate.holds_receives).await?;
        loop {
            let due = {
                let mut late = self.late.lock().unwrap();
                let due = late.front().map(|(at, _)| *at);
                if due.is_some_and(|at| at <= Instant::now()) {
                    return Ok(late.pop_front().unwrap().1);
                }
                due
            };
            let received = tokio::select! {
                biased;
                gone = self.wait(|_| false) => {
                    return Err(gone.expect_err("it waits for nothing else"));
                }
                frame = CanInterface::receive(&self.inner) => frame?,
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    continue;
                }
            };
            let comes = Instant::now() + self.gate.borrow().delay;
            let mut late = self.late.lock().unwrap();
            let comes = late.back().map_or(comes, |(last, _)| comes.max(*last));
            late.push_back((comes, received));
        }
    }

    fn take_rx_overflows(&self) -> u32 {
        CanInterface::take_rx_overflows(&self.inner)
    }

    fn is_fd(&self) -> bool {
        CanInterface::is_fd(&self.inner)
    }

    fn bit_rates(&self) -> Option<BusBitRates> {
        CanInterface::bit_rates(&self.inner)
    }

    async fn set_bit_rates(&self, rates: BusBitRates) -> std::io::Result<()> {
        CanInterface::set_bit_rates(&self.inner, rates).await
    }
}

/// A device and a host with a session, both on `BUSES` buses.
struct Rig<const BUSES: usize> {
    device: [Node; BUSES],
    host: [Node; BUSES],
    gates: [watch::Sender<Gate>; BUSES],
    bus: CanBus,
    cmd_tx: mpsc::Sender<Command>,
    /// The number of each call that the device ran
    ran: Rc<RefCell<Vec<u32>>>,
}

fn sim_buses<const BUSES: usize>() -> [Bus; BUSES] {
    let first = Bus::new(BusConfig::classic(BitRate::M1));
    std::array::from_fn(|index| match index {
        0 => first.clone(),
        _ => first.beside(BusConfig::classic(BitRate::M1)),
    })
}

/// A host's node on each bus. As a PC's controllers, they keep their frames over a bus-off.
fn host_nodes<const BUSES: usize>(buses: &[Bus; BUSES]) -> [Node; BUSES] {
    let config = NodeConfig {
        rx_fifo_len: 4096,
        ..NodeConfig::default()
    };
    buses.each_ref().map(|bus| bus.attach(config.clone()))
}

/// Starts a [Counting](super::redundant) device on the buses.
fn start_twin_device<const BUSES: usize>(
    buses: &[Bus; BUSES],
) -> ([Node; BUSES], Rc<RefCell<Vec<u32>>>) {
    let config = NodeConfig {
        rx_fifo_len: 31,
        cancel_at_bus_off: true,
        ..NodeConfig::default()
    };
    let device = buses.each_ref().map(|bus| bus.attach(config.clone()));
    let ran = Rc::default();
    let can = redundant(&device, &buses[0]);
    tokio::task::spawn_local(run_device(can, device.clone(), Rc::clone(&ran)));
    (device, ran)
}

impl<const BUSES: usize> Rig<BUSES> {
    async fn start(name: &str) -> Self {
        let buses = sim_buses();
        let (device, ran) = start_twin_device(&buses);
        let host = host_nodes(&buses);
        let gates = std::array::from_fn(|_| watch::Sender::new(Gate::default()));
        let mut channels = Vec::new();
        for (index, (node, gate)) in host.iter().zip(&gates).enumerate() {
            let adapter = Adapter::new(node, gate.subscribe());
            let name = format!("{name} {index}");
            channels.push(CanBus::attach(name, adapter, CanBusConfig::new()).unwrap());
        }
        let bus = CanBus::redundant(name, channels, None).await.unwrap();
        Self::connect(device, host, gates, bus, ran).await
    }

    /// The same, over a bus that is opened by its name. One per test.
    async fn open(name: &str) -> Self {
        let buses = sim_buses();
        let (device, ran) = start_twin_device(&buses);
        let host = host_nodes(&buses);
        let gates = std::array::from_fn(|_| watch::Sender::new(Gate::default()));
        let twins = host
            .iter()
            .cloned()
            .zip(gates.iter().map(watch::Sender::subscribe));
        CONTROLLERS.with(|controllers| *controllers.borrow_mut() = twins.collect());
        let bus = find_or_open(name).await.unwrap();
        Self::connect(device, host, gates, bus, ran).await
    }

    async fn connect(
        device: [Node; BUSES],
        host: [Node; BUSES],
        gates: [watch::Sender<Gate>; BUSES],
        bus: CanBus,
        ran: Rc<RefCell<Vec<u32>>>,
    ) -> Self {
        let (cmd_tx, _host_loop) = start_host(&bus, node_id(1));
        connect(&cmd_tx, (0, 3)).await.result.unwrap();
        Rig {
            device,
            host,
            gates,
            bus,
            cmd_tx,
            ran,
        }
    }

    /// Call `n`, whose reply has 43 frames.
    async fn call(&self, n: u32) {
        self.call_within(n, Duration::from_millis(500)).await;
    }

    async fn call_within(&self, n: u32, timeout: Duration) {
        let payload = n.to_le_bytes();
        let reply = request(&self.cmd_tx, &payload, timeout).await;
        let reply = reply.unwrap_or_else(|e| panic!("call {n}: {e:?}"));
        assert_eq!((&reply[..4], reply.len()), (&payload[..], 300));
    }

    /// The device ran each of the calls `0..count` once, in order.
    fn assert_ran_once(&self, count: u32) {
        assert_eq!(*self.ran.borrow(), (0..count).collect::<Vec<_>>());
    }
}

fn run_local(test: impl Future<Output = ()>) -> impl Future<Output = ()> {
    async {
        let local = tokio::task::LocalSet::new();
        local.run_until(test).await;
    }
}

/// Each bus in turn breaks in the middle of a reply, on the device's side or the host's, and comes back.
async fn calls_go_on<const BUSES: usize>(how: Break) {
    let rig = Rig::<BUSES>::start(&format!("twin {BUSES} {how:?}")).await;
    for n in 0..60u32 {
        let broken = n as usize / 2 % BUSES;
        let side = if n % 4 < 2 { &rig.device } else { &rig.host };
        let breaking = async {
            // a reply takes 6 ms
            tokio::time::sleep(Duration::from_micros(500 + u64::from(n) * 83)).await;
            match (n % 2, how) {
                (0, Break::Cut) => side[broken].set_connected(false),
                (0, Break::BusOff) => side[broken].force_bus_off(),
                _ => side[broken].set_connected(true),
            }
        };
        tokio::join!(rig.call(n), breaking);
    }
    rig.assert_ran_once(60);
}

#[tokio::test(start_paused = true)]
async fn a_pc_goes_on_when_one_of_two_buses_is_cut() {
    run_local(calls_go_on::<2>(Break::Cut)).await;
}

#[tokio::test(start_paused = true)]
async fn a_pc_goes_on_when_one_of_two_buses_goes_off() {
    run_local(calls_go_on::<2>(Break::BusOff)).await;
}

#[tokio::test(start_paused = true)]
async fn a_pc_goes_on_when_one_of_three_buses_is_cut() {
    run_local(calls_go_on::<3>(Break::Cut)).await;
}

/// As [calls_go_on], and the buses that work have an adapter which hands frames over 2 ms late: when the broken bus is
/// back in the middle of a reply, its frames come before those that only the others have.
async fn a_bus_that_returns_ahead_of_the_others_loses_nothing<const BUSES: usize>() {
    let rig = Rig::<BUSES>::start(&format!("ahead {BUSES}")).await;
    for n in 0..60u32 {
        let broken = n as usize / 2 % BUSES;
        for (bus, gate) in rig.gates.iter().enumerate() {
            let is_late = bus != broken;
            let delay = Duration::from_millis(if is_late { 2 } else { 0 });
            gate.send_modify(|gate| gate.delay = delay);
        }
        let side = if n % 4 < 2 { &rig.device } else { &rig.host };
        let breaking = async {
            tokio::time::sleep(Duration::from_micros(500 + u64::from(n) * 83)).await;
            side[broken].set_connected(n % 2 == 1);
        };
        tokio::join!(rig.call(n), breaking);
    }
    rig.assert_ran_once(60);
}

#[tokio::test(start_paused = true)]
async fn one_of_two_buses_returns_ahead_of_the_other() {
    run_local(a_bus_that_returns_ahead_of_the_others_loses_nothing::<2>()).await;
}

#[tokio::test(start_paused = true)]
async fn one_of_three_buses_returns_ahead_of_the_others() {
    run_local(a_bus_that_returns_ahead_of_the_others_loses_nothing::<3>()).await;
}

/// Channel 1 neither sends a frame nor gives it back for `time`, then it does both.
async fn a_refused_take_back(name: &str, time: Duration) {
    let rig = Rig::<2>::start(name).await;
    rig.call(0).await;
    let refuse = |is_so| {
        rig.gates[1].send_modify(|gate| {
            gate.holds_sends = is_so;
            gate.refuses = is_so;
        });
    };
    refuse(true);
    let releasing = async {
        tokio::time::sleep(time).await;
        refuse(false);
    };
    let calls = async {
        for n in 1..4 {
            rig.call_within(n, Duration::from_secs(3)).await;
        }
    };
    tokio::join!(calls, releasing);
    tokio::time::sleep(Duration::from_secs(1)).await;
    rig.call(4).await;
    rig.assert_ran_once(5);
    assert_eq!(rig.bus.closed(), None);
    let channel = &rig.bus.channels()[1];
    assert_eq!(
        (channel.taken_back, channel.works),
        (1, true),
        "{channel:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_frame_that_is_taken_back_late_does_not_run_twice() {
    run_local(a_refused_take_back("refused", Duration::from_millis(100))).await;
}

/// Longer than a send waits for it.
#[tokio::test(start_paused = true)]
async fn taking_a_frame_back_goes_on_in_the_background() {
    run_local(a_refused_take_back(
        "refused long",
        Duration::from_millis(800),
    ))
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_closes_when_a_frame_is_never_taken_back() {
    run_local(async {
        let rig = Rig::<2>::start("never").await;
        rig.gates[1].send_modify(|gate| {
            gate.holds_sends = true;
            gate.refuses = true;
        });
        rig.call(0).await;
        let next = request(&rig.cmd_tx, &1u32.to_le_bytes(), Duration::from_secs(5)).await;
        next.expect_err("nothing is sent while the frame could go out");
        let reason = rig.bus.closed().expect("it waited long enough");
        assert!(
            reason.contains("never 1 did not take a frame back"),
            "{reason}"
        );
        rig.assert_ran_once(1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_that_closes_takes_its_frames_back_first() {
    run_local(async {
        let rig = Rig::<2>::start("closing").await;
        rig.call(0).await;
        rig.host[1].set_connected(false);
        let payload = 1u32.to_le_bytes();
        let closing = async {
            // bus 0 has the request out, bus 1 still has its time for that
            tokio::time::sleep(Duration::from_millis(3)).await;
            assert_eq!(rig.host[1].waiting(), 1);
            rig.bus.close().await.unwrap();
        };
        let request = request(&rig.cmd_tx, &payload, Duration::from_millis(500));
        let (reply, ()) = tokio::join!(request, closing);
        reply.expect_err("a reply takes 6 ms");
        assert_eq!(rig.host[1].waiting(), 0, "nothing is left to go out");
        rig.host[1].set_connected(true);
        tokio::time::sleep(Duration::from_millis(100)).await;
        rig.assert_ran_once(2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_channel_that_is_plugged_in_again_works_again() {
    run_local(async {
        let rig = Rig::<2>::open("sim_twin#0@500k+sim_twin#1@500k").await;
        rig.call(0).await;
        rig.gates[1].send_modify(|gate| gate.is_gone = true);
        rig.call(1).await;
        // opening it fails after 1 s, and works 2 s later
        tokio::time::sleep(Duration::from_secs(2)).await;
        let failed = rig.bus.channels()[1].failed.clone();
        assert!(failed.is_some_and(|why| why.contains("unplugged")));
        rig.gates[1].send_modify(|gate| gate.is_gone = false);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(rig.bus.channels()[1].failed, None);
        rig.call(2).await;

        // now the bus depends on it
        rig.gates[0].send_modify(|gate| gate.is_gone = true);
        for n in 3..6 {
            rig.call(n).await;
        }
        rig.assert_ran_once(6);
        assert!(rig.bus.channels()[0].failed.is_some());
    })
    .await;
}

/// One channel keeps the frames of many replies and hands them over at once: none of them counts again.
async fn a_late_burst_is_dropped<const BUSES: usize>() {
    let rig = Rig::<BUSES>::start(&format!("burst {BUSES}")).await;
    let mut n = 0;
    for calls in [1, 2, 10, 30] {
        for late in 0..BUSES {
            rig.gates[late].send_modify(|gate| gate.holds_receives = true);
            for _ in 0..calls {
                rig.call(n).await;
                n += 1;
            }
            rig.gates[late].send_modify(|gate| gate.holds_receives = false);
            rig.call(n).await;
            n += 1;
        }
    }
    rig.assert_ran_once(n);
    assert_eq!(
        rig.bus.stats(),
        CanStats::default(),
        "every frame once, in order"
    );
}

#[tokio::test(start_paused = true)]
async fn a_late_burst_of_one_of_two_channels_is_dropped() {
    run_local(a_late_burst_is_dropped::<2>()).await;
}

#[tokio::test(start_paused = true)]
async fn a_late_burst_of_one_of_three_channels_is_dropped() {
    run_local(a_late_burst_is_dropped::<3>()).await;
}

/// An adapter sends its copy of a request 0 to 58 ms late. Past 20 ms it is taken back.
async fn a_late_request_runs_once<const BUSES: usize>() {
    let rig = Rig::<BUSES>::start(&format!("late request {BUSES}")).await;
    for n in 0..30u32 {
        let late = &rig.gates[n as usize % BUSES];
        late.send_modify(|gate| gate.holds_sends = true);
        let releasing = async {
            tokio::time::sleep(Duration::from_millis(u64::from(n) * 2)).await;
            late.send_modify(|gate| gate.holds_sends = false);
        };
        tokio::join!(rig.call(n), releasing);
    }
    // whatever is still on its way
    tokio::time::sleep(Duration::from_secs(1)).await;
    rig.assert_ran_once(30);
    let taken_back: u32 = rig.bus.channels().iter().map(|c| c.taken_back).sum();
    assert!(taken_back > 0, "the test holds some for longer than that");
}

#[tokio::test(start_paused = true)]
async fn a_request_that_one_of_two_channels_sends_late_runs_once() {
    run_local(a_late_request_runs_once::<2>()).await;
}

#[tokio::test(start_paused = true)]
async fn a_request_that_one_of_three_channels_sends_late_runs_once() {
    run_local(a_late_request_runs_once::<3>()).await;
}

#[tokio::test(start_paused = true)]
async fn the_health_of_each_channel_is_readable() {
    run_local(async {
        let rig = Rig::<2>::start("health").await;
        rig.call(0).await;
        let names = |channels: Vec<ChannelHealth>| -> Vec<(String, bool)> {
            channels.into_iter().map(|c| (c.name, c.works)).collect()
        };
        let both = |second| {
            vec![
                ("health 0".to_owned(), true),
                ("health 1".to_owned(), second),
            ]
        };
        assert_eq!(names(rig.bus.channels()), both(true));

        rig.host[1].set_connected(false);
        for n in 1..5 {
            rig.call(n).await;
        }
        // the frames that bus 1 missed are known to be missing once they are too old to come
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(names(rig.bus.channels()), both(false));
        let cut = &rig.bus.channels()[1];
        assert!(cut.taken_back > 0, "{cut:?}");
        assert!(cut.missing > 0, "{cut:?}");
        assert!(cut.silent_for >= Some(Duration::from_secs(1)), "{cut:?}");
        assert_eq!(cut.failed, None);

        rig.host[1].set_connected(true);
        // a silent channel is tried every 5 s
        tokio::time::sleep(Duration::from_secs(5)).await;
        for n in 5..8 {
            rig.call(n).await;
        }
        assert_eq!(names(rig.bus.channels()), both(true));
        rig.assert_ran_once(8);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_channel_that_fails_does_not_close_the_bus_and_all_of_them_do() {
    run_local(async {
        let rig = Rig::<3>::start("unplugged").await;
        rig.call(0).await;
        for (index, gate) in rig.gates[..2].iter().enumerate() {
            gate.send_modify(|gate| gate.is_gone = true);
            let n = u32::try_from(index).unwrap() * 2 + 1;
            rig.call(n).await;
            rig.call(n + 1).await;
            let channel = &rig.bus.channels()[index];
            let reason = channel.failed.as_deref().unwrap_or_default();
            assert!(reason.contains("unplugged"), "{channel:?}");
            assert!(!channel.works, "{channel:?}");
        }
        assert_eq!(rig.bus.closed(), None);
        rig.assert_ran_once(5);

        rig.gates[2].send_modify(|gate| gate.is_gone = true);
        tokio::time::sleep(Duration::from_millis(1)).await;
        let reason = rig.bus.closed().expect("no channel is left");
        for name in ["unplugged 0", "unplugged 1", "unplugged 2"] {
            assert!(reason.contains(name), "{reason}");
        }
    })
    .await;
}

fn attach_plain(name: &str, bus: &Bus) -> CanBus {
    attach_host(name, bus).0
}

async fn refused(name: &str, channels: Vec<CanBus>, rates: Option<BusBitRates>) -> String {
    let made = CanBus::redundant(name, channels, rates).await;
    format!("{:#}", made.err().expect("it is refused"))
}

#[tokio::test(start_paused = true)]
async fn channels_that_do_not_fit_are_refused() {
    let [first, second] = sim_buses();
    let a = attach_plain("fit a", &first);
    let b = attach_plain("fit b", &second);

    let error = refused("fit", vec![a.clone()], None).await;
    assert!(error.contains("2 to 8 channels, not 1"), "{error}");
    let error = refused("fit", vec![a.clone(), b.clone(), a.clone()], None).await;
    assert!(error.contains("fit a is in it twice"), "{error}");

    let other = SimInterface::new(second.attach(NodeConfig::default()), false);
    let config = CanBusConfig::new().own(node_id(40));
    let other = CanBus::attach("fit other", other, config).unwrap();
    let error = refused("fit", vec![a.clone(), other], None).await;
    assert!(error.contains("node 40"), "{error}");

    let rates = parse_bit_rates("250k").unwrap();
    let error = refused("fit", vec![a.clone(), b.clone()], Some(rates)).await;
    assert!(error.contains("one bit rate"), "{error}");

    let denied = SimInterface {
        denied: Some("needs CAP_NET_ADMIN"),
        ..SimInterface::new(second.attach(NodeConfig::default()), false)
    };
    let denied = CanBus::attach("fit denied", denied, CanBusConfig::new()).unwrap();
    let made = CanBus::redundant("fit", vec![a.clone(), denied], None).await;
    // without the chain of causes, as some callers show it
    let error = made.err().expect("it is refused").to_string();
    let why = "fit denied can't be one of several: needs CAP_NET_ADMIN";
    assert!(error.contains(why), "{error}");

    let port = a.chorus();
    let error = refused("fit", vec![a.clone(), b.clone()], None).await;
    assert!(error.contains("fit a is in use"), "{error}");
    drop(port);

    // nothing of that changed the channels
    let bus = CanBus::redundant("fit", vec![a, b], None).await.unwrap();
    let names: Vec<_> = bus.channels().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["fit a", "fit b"]);
}

#[tokio::test(start_paused = true)]
async fn virtual_channels_need_the_bit_rate_from_elsewhere() {
    let [first, second] = sim_buses();
    let attach = |name: &str, bus: &Bus| {
        let interface = SimInterface::fixed_rates(bus.attach(NodeConfig::default()), false);
        CanBus::attach(name, interface, CanBusConfig::new()).unwrap()
    };
    let (a, b) = (attach("virtual a", &first), attach("virtual b", &second));
    let error = refused("virtual", vec![a.clone(), b.clone()], None).await;
    assert!(error.contains("no channel tells its bit rate"), "{error}");

    let rates = parse_bit_rates("1M").unwrap();
    let bus = CanBus::redundant("virtual", vec![a, b], Some(rates)).await;
    assert_eq!(bus.unwrap().bit_rates(), None, "it can't switch them");
}

#[tokio::test(start_paused = true)]
async fn all_channels_switch_their_bit_rate_together() {
    let [first, second] = sim_buses();
    let a = SimInterface::new(first.attach(NodeConfig::default()), false);
    let b = SimInterface::new(second.attach(NodeConfig::default()), false);
    let switches = [&a, &b].map(|i| i.switches.clone().unwrap());
    let attach = |name, interface| CanBus::attach(name, interface, CanBusConfig::new()).unwrap();
    let channels = vec![attach("rates a", a), attach("rates b", b)];
    let bus = CanBus::redundant("rates", channels, None).await.unwrap();
    let rates = parse_bit_rates("250k").unwrap();
    bus.set_bit_rates(rates).await.unwrap();
    assert_eq!(bus.bit_rates(), Some(rates));
    for switches in switches {
        let switched: Vec<_> = switches.lock().unwrap().iter().map(|(_, r)| *r).collect();
        assert_eq!(switched, [rates]);
    }
}

#[test]
fn a_bus_name_joins_the_names_of_its_channels() {
    let parts = |name: &str| -> Option<Vec<(String, bool)>> {
        let channels = channels_of(name)?.into_iter();
        Some(channels.map(|c| (c.name, c.rates.is_some())).collect())
    };
    let part = |name: &str, has_rates| (name.to_owned(), has_rates);
    assert_eq!(
        parts("can0+can1+can2"),
        Some(vec![
            part("can0", false),
            part("can1", false),
            part("can2", false)
        ])
    );
    assert_eq!(
        parts("gs_usb:A#0@1M+gs_usb:A#1@1M"),
        Some(vec![
            part("gs_usb:A#0@1M", false),
            part("gs_usb:A#1@1M", false)
        ])
    );
    // an interface that has no bit rate gets one for the window
    assert_eq!(
        parts("vcan0@1M+vcan1@1M"),
        Some(vec![part("vcan0", true), part("vcan1", true)])
    );
    // one interface: a `+` in the label of a board
    for name in ["can0", "gs_usb@500k", "ww_can:left+right@1M", "can0+", "+"] {
        assert_eq!(parts(name), None, "{name}");
    }
    assert!(has_channel("vcan0@1M+vcan1@1M", "vcan1"));
    assert!(!has_channel("can0+can1", "can"));
}

thread_local! {
    /// The controllers that `sim_twin#CHANNEL` names open, with their adapters' gates
    static CONTROLLERS: RefCell<Vec<(Node, watch::Receiver<Gate>)>> = const { RefCell::new(Vec::new()) };
}

/// Attaches a channel of [CONTROLLERS] as `name`.
fn open_twin(name: String) -> OpenFuture {
    let controllers = CONTROLLERS.with(|controllers| controllers.borrow().clone());
    Box::pin(async move {
        let channel = AdapterName::parse("sim_twin", &name)?.channel;
        let index = usize::try_from(channel.unwrap_or(0))?;
        let Some((node, gate)) = controllers.get(index) else {
            bail!("no channel {index}");
        };
        if gate.borrow().is_gone {
            bail!("channel {index} is not plugged in");
        }
        // one that was just plugged in has no frames of before
        while node.try_recv().is_some() {}
        let adapter = Adapter::new(node, gate.clone());
        CanBus::attach(name, adapter, CanBusConfig::new())
    })
}

fn list_twin() -> ListFuture {
    Box::pin(async { Ok(Vec::new()) })
}

inventory::submit! { CanOpener::new("sim_twin", open_twin, list_twin) }

#[tokio::test(start_paused = true)]
async fn a_name_of_two_channels_opens_one_bus() {
    run_local(async {
        // the simulated interfaces tell 500 kbit/s, whatever their names say
        let name = "sim_twin#0@500k+sim_twin#1@500k";
        let rig = Rig::<2>::open(name).await;
        let bus = &rig.bus;
        assert_eq!(bus.name(), name);
        let again = find_or_open(name).await.unwrap();
        assert!(Arc::ptr_eq(&bus.shared, &again.shared), "one bus per name");
        rig.call(0).await;
        rig.assert_ran_once(1);

        // a channel is no bus of its own meanwhile, and one again afterwards
        let channel = find_or_open("sim_twin#1@500k").await.unwrap();
        let reason = channel.closed().expect("the other bus has it");
        assert!(reason.contains(name), "{reason}");
        drop(channel);
        bus.close().await.unwrap();
        let channel = find_or_open("sim_twin#1@500k").await.unwrap();
        assert_eq!(channel.closed(), None);

        let error = find_or_open("sim_twin#0@500k+sim_twin#5@500k").await;
        let error = format!("{:#}", error.err().unwrap());
        assert!(error.contains("no channel 5"), "{error}");
    })
    .await;
}
