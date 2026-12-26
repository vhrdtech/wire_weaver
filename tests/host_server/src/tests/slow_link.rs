//! A long message on a slow link (SRV-120): its bytes are a sign of life although no message is complete for longer
//! than the peer timeout, both ways; bytes that stop coming end the link. Client, link and server run on tokio's
//! paused time in one thread, so no real time decides.

use std::io;

use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::time::Instant as TokioInstant;
use tokio_util::compat::TokioAsyncReadCompatExt;
use wire_weaver_client::StreamOpener;
use wire_weaver_server::byte_stream::handed_in;
use ww_device::DownReason;

use super::*;

/// Bytes a slow link carries each [TICK].
const SLOW_BYTES: usize = 100;
/// How often a slow link carries something.
const TICK: Duration = Duration::from_secs(1);
/// The bytes of a long message: 35 s on a slow link, over three times the peer timeout.
const LONG: usize = 3500;
/// The peer timeout of both sides.
const PEER_TIMEOUT: Duration = Duration::from_millis(ww_link::PEER_TIMEOUT_MS);
/// How late a server may notice silence: it looks when its ping is due.
const PING_INTERVAL: Duration = Duration::from_millis(ww_link::PING_INTERVAL_MS);

/// What the link does with bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pace {
    /// Carries them at once.
    Fast,
    /// Carries [SLOW_BYTES] each [TICK].
    Slow,
    /// Carries nothing and stays open.
    Dead,
}

/// Carries one way of the link, at the pace of the moment.
async fn carry(
    mut from: ReadHalf<tokio::io::DuplexStream>,
    mut to: WriteHalf<tokio::io::DuplexStream>,
    mut pace: watch::Receiver<Pace>,
) -> io::Result<()> {
    let mut buf = [0; SLOW_BYTES];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            return to.shutdown().await;
        }
        if *pace.borrow() == Pace::Slow {
            tokio::time::sleep(TICK).await;
        }
        if pace.wait_for(|pace| *pace != Pace::Dead).await.is_err() {
            return Ok(());
        }
        to.write_all(&buf[..n]).await?;
    }
}

/// Why each connection of a server ended, as [Server::on_end] told.
type Ends = Arc<Mutex<Vec<DownReason>>>;

/// A bench whose clients come over a link of the sender's pace, and why its connections ended.
fn slow_bench() -> (Bench, watch::Sender<Pace>, Ends) {
    let (pace, paced) = watch::channel(Pace::Fast);
    let (sender, handed) = handed_in(1);
    let opener = StreamOpener::new("slow link", move || {
        let (mut sender, paced) = (sender.clone(), paced.clone());
        async move {
            let (client, near) = tokio::io::duplex(SLOW_BYTES);
            let (far, server) = tokio::io::duplex(SLOW_BYTES);
            let (near_read, near_write) = tokio::io::split(near);
            let (far_read, far_write) = tokio::io::split(far);
            tokio::spawn(carry(near_read, far_write, paced.clone()));
            tokio::spawn(carry(far_read, near_write, paced));
            sender
                .serve_stream(server.compat(), Peer::Unknown)
                .await
                .map_err(|_| io::Error::other("the listener is gone"))?;
            Ok(client.compat())
        }
    });
    let ends = Ends::default();
    let told = ends.clone();
    let bench = start_bench!(
        listen(
            handed,
            PreambleFraming::new("host server 0.1.0", MESSAGE_LEN_MAX),
            TokioClock::new()
        ),
        Reach::Stream(opener),
        small(),
        false,
        move |server: Server<TokioClock>| server
            .on_end(move |_, why| told.lock().unwrap().push(why)),
    );
    (bench, pace, ends)
}

#[tokio::test(start_paused = true)]
async fn a_long_request_on_a_slow_link_keeps_it() {
    let (bench, pace, ends) = slow_bench();
    let client = bench.connect().await;
    pace.send_replace(Pace::Slow);
    let start = TokioInstant::now();
    let len = client
        .measure(vec![7; LONG])
        .with_timeout(10 * PEER_TIMEOUT)
        .call()
        .await
        .expect("the request arrives");
    assert_eq!(len as usize, LONG);
    assert!(
        start.elapsed() > 2 * PEER_TIMEOUT,
        "the link was slow: {:?}",
        start.elapsed()
    );
    assert_eq!(*ends.lock().unwrap(), []);
}

#[tokio::test(start_paused = true)]
async fn a_long_answer_on_a_slow_link_keeps_it() {
    let (bench, pace, ends) = slow_bench();
    let client = bench.connect().await;
    pace.send_replace(Pace::Slow);
    let start = TokioInstant::now();
    let bytes = client
        .big(LONG as u32)
        .with_timeout(10 * PEER_TIMEOUT)
        .call()
        .await
        .expect("the answer arrives");
    assert_eq!(bytes.len(), LONG);
    assert!(
        start.elapsed() > 2 * PEER_TIMEOUT,
        "the link was slow: {:?}",
        start.elapsed()
    );
    assert_eq!(*ends.lock().unwrap(), []);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_stops_halfway_ends_the_link() {
    let (bench, pace, ends) = slow_bench();
    let client = bench.connect().await;
    pace.send_replace(Pace::Slow);
    let bytes = vec![7; LONG];
    let call = client.measure(bytes).with_timeout(10 * PEER_TIMEOUT).call();
    let stop = async {
        tokio::time::sleep(15 * TICK).await;
        pace.send_replace(Pace::Dead);
        let start = TokioInstant::now();
        while ends.lock().unwrap().is_empty() {
            tokio::time::sleep(TICK / 10).await;
        }
        start.elapsed()
    };
    let (answer, silent) = tokio::join!(call, stop);
    assert!(answer.is_err(), "the link is gone: {answer:?}");
    assert_eq!(*ends.lock().unwrap(), [DownReason::PeerTimeout]);
    assert!(
        silent <= PEER_TIMEOUT + PING_INTERVAL + TICK,
        "silence is noticed in time: {silent:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_client_that_leaves_is_told_as_the_reason() {
    let (bench, _pace, ends) = slow_bench();
    let client = bench.connect().await;
    assert_eq!(client.echo(5).call().await.unwrap(), 5);
    drop(client);
    assert_eq!(bench.shared.ended(0).await, [Ending::End, Ending::Drop]);
    assert!(
        matches!(ends.lock().unwrap()[..], [DownReason::Disconnect(_)]),
        "{ends:?}"
    );
}
