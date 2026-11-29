//! The edges stream across a datagram lost on its way to the host, an overflow on the device and a resume, over the
//! simulated UDP: the run that the book's figure of positions is drawn from.

use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Duration;

use book_outputs::svg::Svg;
use capture::Analyzer;
use capture_api::{Edge, StreamConfig};
use tokio::sync::oneshot;
use wire_weaver_client::in_process::{self, Disconnected, UdpAddr, UdpPort};
use wire_weaver_client::{Cause, PositionedStream, StreamEvent};
use ww_device::udp::DatagramSocket;
use ww_si::{Fixed, Index};

/// The simulated UDP port of the device, losing the next datagram to the host once `lose_next` is set.
struct LosingPort {
    port: UdpPort,
    lose_next: Rc<Cell<bool>>,
}

impl DatagramSocket for LosingPort {
    type Addr = UdpAddr;
    type RecvError = Disconnected;
    type SendError = Disconnected;

    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, UdpAddr), Disconnected> {
        self.port.recv_from(buf).await
    }

    async fn send_to(&self, datagram: &[u8], addr: UdpAddr) -> Result<(), Disconnected> {
        if self.lose_next.replace(false) {
            return Ok(());
        }
        self.port.send_to(datagram, addr).await
    }
}

/// One burst the device recorded: its first edge's position on the device, its edges, how many of them the device
/// sent, and what became of them.
struct Burst {
    first: u64,
    edges: u64,
    sent: u64,
    what: &'static str,
}

/// The label of a burst whose datagram is lost: the answer to its `record` call is lost with it.
const DATAGRAM_LOST: &str = "sent, datagram lost";
/// The label of a burst recorded while the stream is closed.
const NO_HOST: &str = "dropped: no host";

/// What the host saw, in order.
#[derive(Debug, PartialEq)]
enum Seen {
    Edge(u64),
    Gap { at: u64, units: u64, cause: Cause },
    Closed { cursor: u64 },
    Resumed { cursor: u64 },
}

/// Receives `n` events of `edges` into `seen`.
async fn receive(edges: &mut PositionedStream<Edge>, n: usize, seen: &mut Vec<Seen>) {
    for _ in 0..n {
        match edges.recv_event().await.expect("an event") {
            StreamEvent::Item { pos, .. } => seen.push(Seen::Edge(pos)),
            StreamEvent::Gap {
                at, units, cause, ..
            } => seen.push(Seen::Gap { at, units, cause }),
            StreamEvent::Resumed { cursor, .. } => seen.push(Seen::Resumed {
                cursor: cursor.pos.0,
            }),
            ev => panic!("{ev:?}"),
        }
    }
}

/// Records `samples` samples, in which input 0 changes `samples - 1` times (or `samples` times after the first
/// burst), and notes the burst: the device sends at most [capture::EDGES_PER_BURST_MAX] edges of it while the
/// stream is open, none while it is closed.
async fn record(host: &Analyzer, bursts: &mut Vec<Burst>, samples: u16, what: &'static str) {
    let first = bursts.last().map_or(0, |b| b.first + b.edges);
    let edges = if bursts.is_empty() {
        u64::from(samples) - 1
    } else {
        u64::from(samples)
    };
    let sent = if what == NO_HOST {
        0
    } else {
        edges.min(capture::EDGES_PER_BURST_MAX as u64)
    };
    bursts.push(Burst {
        first,
        edges,
        sent,
        what,
    });
    let answer = host.record(Fixed::try_new(samples).unwrap()).call().await;
    if what != DATAGRAM_LOST {
        answer.expect("recorded");
    }
}

#[tokio::test(start_paused = true)]
async fn book_output_positions() {
    let path = "capture/positions";
    let local = tokio::task::LocalSet::new();
    let lose_next = Rc::new(Cell::new(false));
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let socket = LosingPort {
        port: in_process::udp_device(path),
        lose_next: lose_next.clone(),
    };
    let device = local.spawn_local(capture::simulated_udp(socket, async {
        _ = stop_rx.await;
    }));
    let (bursts, seen) = local
        .run_until(async {
            let host = Analyzer::config(|c| c.in_process_path(path.to_owned()).no_ww_usb())
                .connect()
                .await
                .expect("connects");
            let mut bursts = vec![];
            let mut seen = vec![];
            let mut edges = host.edges().call().await.unwrap();
            let config = StreamConfig {
                rate: Fixed::try_new(1_000_000).unwrap(),
                trigger: Index::try_new(0).unwrap(),
            };
            let (_, _samples) = host.samples(config).call().await.unwrap().unwrap();
            record(&host, &mut bursts, 4, "sent").await;
            receive(&mut edges, 3, &mut seen).await;
            // the datagram with this burst's edges, and the answer to `record`, never arrives
            lose_next.set(true);
            record(&host, &mut bursts, 4, DATAGRAM_LOST).await;
            record(&host, &mut bursts, 4, "sent").await;
            receive(&mut edges, 5, &mut seen).await;
            record(&host, &mut bursts, 12, "8 sent, 4 dropped").await;
            receive(&mut edges, 8, &mut seen).await;
            let cursor = edges.cursor().expect("a cursor after an item");
            seen.push(Seen::Closed {
                cursor: cursor.pos.0,
            });
            edges.close().await.unwrap();
            drop(edges);
            record(&host, &mut bursts, 4, NO_HOST).await;
            let mut edges = host.edges_resume(cursor).call().await.unwrap();
            record(&host, &mut bursts, 4, "sent").await;
            receive(&mut edges, 6, &mut seen).await;
            assert!(
                tokio::time::timeout(Duration::from_secs(1), edges.recv_event())
                    .await
                    .is_err(),
                "nothing more"
            );
            _ = stop_tx.send(());
            device.await.expect("the device runs to its stop");
            (bursts, seen)
        })
        .await;
    assert_eq!(
        seen.iter()
            .filter(|s| matches!(s, Seen::Gap { .. }))
            .collect::<Vec<_>>(),
        [
            &Seen::Gap {
                at: 3,
                units: 4,
                cause: Cause::Link
            },
            &Seen::Gap {
                at: 19,
                units: 8,
                cause: Cause::Device
            },
        ]
    );
    book_outputs::check("capture/positions.txt", &transcript(&seen));
    book_outputs::check("capture/positions.svg", &figure(&bursts, &seen));
}

/// What the host saw, one line per event, runs of edges in one line.
fn transcript(seen: &[Seen]) -> String {
    let mut out = String::new();
    let mut run: Option<(u64, u64)> = None;
    let flush = |out: &mut String, run: &mut Option<(u64, u64)>| {
        if let Some((a, b)) = run.take() {
            writeln!(out, "edges {a} to {b}").unwrap();
        }
    };
    for s in seen {
        match s {
            Seen::Edge(pos) => match &mut run {
                Some((_, b)) if *b + 1 == *pos => *b = *pos,
                _ => {
                    flush(&mut out, &mut run);
                    run = Some((*pos, *pos));
                }
            },
            Seen::Gap { at, units, cause } => {
                flush(&mut out, &mut run);
                writeln!(out, "gap at {at}: {units} edges, cause {cause:?}").unwrap();
            }
            Seen::Closed { cursor } => {
                flush(&mut out, &mut run);
                writeln!(out, "closed, cursor at {cursor}").unwrap();
            }
            Seen::Resumed { cursor } => {
                flush(&mut out, &mut run);
                writeln!(out, "resumed from {cursor}").unwrap();
            }
        }
    }
    flush(&mut out, &mut run);
    out
}

/// The positions of the run: the device's bursts above, what the host saw below, on one axis of positions.
fn figure(bursts: &[Burst], seen: &[Seen]) -> String {
    const LEFT: f64 = 130.0;
    const RIGHT: f64 = 700.0;
    const DEVICE_Y: f64 = 70.0;
    const HOST_Y: f64 = 170.0;
    const AXIS_Y: f64 = 250.0;
    let end = bursts.last().map_or(1, |b| b.first + b.edges);
    let step = (RIGHT - LEFT) / end as f64;
    let x = |pos: u64| LEFT + pos as f64 * step;
    let mut svg = Svg::new(
        720.0,
        290.0,
        "Positions of the edges stream over one run. Above, the bursts the device recorded, each edge numbered. \
         Edges the device sent are on blue, those it dropped on amber. Below, what the host saw: edges as dots, a gap of 4 edges whose datagram was lost on the link, the stream \
         closed and resumed from its cursor at 19, and a gap of 8 edges the device dropped, which the first event \
         after the resume reported.",
    );
    svg.text((20.0, DEVICE_Y + 4.0), "start", "strong", "Device");
    svg.text((20.0, HOST_Y + 4.0), "start", "strong", "Host");
    svg.text((20.0, AXIS_Y + 4.0), "start", "soft", "Position");
    for (i, b) in bursts.iter().enumerate() {
        let (a, m, z) = (x(b.first), x(b.first + b.sent), x(b.first + b.edges));
        // sent in blue, dropped on the device in amber
        if m > a {
            svg.rect(
                (a + 1.0, DEVICE_Y - 12.0),
                (m - a - 2.0, 24.0),
                4.0,
                "tint-blue",
            );
        }
        if z > m {
            svg.rect(
                (m + 1.0, DEVICE_Y - 12.0),
                (z - m - 2.0, 24.0),
                4.0,
                "tint-amber",
            );
        }
        for pos in b.first..b.first + b.edges {
            svg.circle((x(pos) + step / 2.0, DEVICE_Y), 3.0, "ink");
        }
        // labels alternate above and below, so that short bursts don't overlap
        let label_y = if i % 2 == 0 {
            DEVICE_Y - 20.0
        } else {
            DEVICE_Y + 30.0
        };
        svg.text(((a + z) / 2.0, label_y), "middle", "small", b.what);
    }
    svg.line((LEFT, HOST_Y), (RIGHT, HOST_Y), "thin dash");
    for s in seen {
        match s {
            Seen::Edge(pos) => svg.circle((x(*pos) + step / 2.0, HOST_Y), 4.0, "blue"),
            Seen::Gap { at, units, cause } => {
                let (a, z) = (x(*at), x(at + units));
                svg.rect(
                    (a + 1.0, HOST_Y - 10.0),
                    (z - a - 2.0, 20.0),
                    4.0,
                    "tint-amber",
                );
                svg.text(
                    ((a + z) / 2.0, HOST_Y + 28.0),
                    "middle",
                    "accent small",
                    &format!("gap: {units}, {cause:?}"),
                );
            }
            Seen::Closed { cursor } => {
                svg.line(
                    (x(*cursor), HOST_Y - 30.0),
                    (x(*cursor), AXIS_Y - 10.0),
                    "accent-line dash",
                );
                svg.text(
                    (x(*cursor) - 4.0, HOST_Y - 34.0),
                    "end",
                    "accent small",
                    &format!("closed at {cursor}"),
                );
            }
            Seen::Resumed { cursor } => svg.text(
                (x(*cursor) + 4.0, HOST_Y - 34.0),
                "start",
                "accent small",
                &format!("resumed from {cursor}"),
            ),
        }
    }
    svg.line((LEFT, AXIS_Y), (RIGHT, AXIS_Y), "line");
    for pos in (0..=end).step_by(5) {
        svg.line((x(pos), AXIS_Y), (x(pos), AXIS_Y + 5.0), "line");
        svg.text(
            (x(pos), AXIS_Y + 20.0),
            "middle",
            "soft small",
            &pos.to_string(),
        );
    }
    svg.finish()
}
