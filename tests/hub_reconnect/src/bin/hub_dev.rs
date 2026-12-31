//! A program that hosts the ww hub when started as one (`ww_hub::main_if_hub`), and otherwise acts as a client of the
//! user's hub:
//! - `hub_dev ensure`: finds the user's hub or starts one (replacing an older one, SRV-30), prints its version
//! - `hub_dev stop`: asks the running hub to exit
//! - `hub_dev hold <socket> <kind>`: holds the device served on `<socket>` directly (`ipc_exclusive`), as a program
//!   of client kind `<kind>` (`Cli`, `Gui`, ...), calling it every 10 ms; prints `holding`, then what happens to the
//!   connection: `disconnected <reason>`, `reconnected <gap in µs> <streams resumed>`, `ok after reconnect` (CLT-43),
//!   `route <route> <route in the connection state>` (CLT-97)
//! - `hub_dev hold-usb <socket> <kind>`: holds the simulated USB device on `<socket>` directly (`usb_sim_path`) with
//!   20 to 40 calls in flight all the time (a batch of 20 sent while the one before is answered) and a counted stream the device feeds; prints `holding`, the connection events
//!   as `hold` does, and every 50 ms `state <calls ok> <calls failed> <slowest batch µs> <ticks> <ticks out of
//!   order>` (CLT-44: a live link handover must show no failed call and no tick out of order)

use clap::Parser;
use wire_weaver_client::hub::{HubClient, ensure_running};

/// A client of the user's hub, or a program that holds a device directly.
#[derive(Parser)]
enum Args {
    /// Find the user's hub or start one, and print its version.
    Ensure,
    /// Ask the running hub to exit.
    Stop,
    /// Hold the device served on a local socket.
    Hold { socket: String, kind: String },
    /// Hold the simulated USB device on a local socket.
    HoldUsb { socket: String, kind: String },
}

fn main() -> Result<(), String> {
    // a hub's stderr goes to hub.log in the runtime dir
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init();
    // first, before any runtime: the hub runs its own
    ww_hub::main_if_hub();
    let args = Args::parse();
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    match args {
        Args::Ensure => rt.block_on(ensure()),
        Args::Stop => rt.block_on(stop()),
        Args::Hold { socket, kind } => rt.block_on(hold_device(&socket, &kind)),
        Args::HoldUsb { socket, kind } => rt.block_on(hold_usb(&socket, &kind)),
    }
}

async fn hold_device(socket: &str, kind: &str) -> Result<(), String> {
    use std::io::Write;
    use wire_weaver_client::{ClientKind, ClientMeta, ConnectionEvent};
    let kind = match kind {
        "Cli" => ClientKind::Cli,
        "Gui" => ClientKind::Gui,
        "Service" => ClientKind::Service,
        "Notebook" => ClientKind::Notebook,
        other => return Err(format!("unknown kind {other}")),
    };
    let client = hub_reconnect::client::Client::config(|c| {
        c.ipc_path(socket.to_string())
            .resolver(tests_common::resolver())
            .ipc_exclusive()
            .client_meta(ClientMeta::new().kind(kind).program("polite-holder"))
    })
    .connect()
    .await
    .map_err(|e| format!("{e:#}"))?;
    let mut events = client.cmd.connection_events();
    let state = connection_state(&client);
    // a counted stream, resumed through the hub after a handover
    let _ticks = client.ticks().call().await.map_err(|e| format!("{e:?}"))?;
    let say = |line: String| {
        println!("{line}");
        let _ = std::io::stdout().flush();
    };
    say("holding".into());
    let mut after_reconnect = false;
    loop {
        while let Ok(event) = events.try_recv() {
            match event {
                ConnectionEvent::Disconnected { reason, .. } => {
                    say(format!("disconnected {reason:?}"))
                }
                ConnectionEvent::Reconnected { gap, resumed, .. } => {
                    after_reconnect = true;
                    say(format!("reconnected {} {resumed}", gap.as_micros()));
                }
                ConnectionEvent::RouteChanged { route } => say(route_line(route, &state)),
                _ => {}
            }
        }
        if client.add(1, 2).call().await.is_ok() && after_reconnect {
            after_reconnect = false;
            say("ok after reconnect".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn hold_usb(socket: &str, kind: &str) -> Result<(), String> {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use wire_weaver_client::{ClientKind, ClientMeta, ConnectionEvent};
    let kind = match kind {
        "Cli" => ClientKind::Cli,
        "Gui" => ClientKind::Gui,
        other => return Err(format!("unknown kind {other}")),
    };
    let client = hub_reconnect::client::Client::config(|c| {
        c.usb_sim_path(socket.to_string())
            .resolver(tests_common::resolver())
            // for a call that is lost: a hub that starts slowly on a loaded PC fails none
            .default_timeout(std::time::Duration::from_secs(10))
            .client_meta(ClientMeta::new().kind(kind).program("live-holder"))
    })
    .connect()
    .await
    .map_err(|e| format!("{e:#}"))?;
    let mut events = client.cmd.connection_events();
    let state = connection_state(&client);
    let mut ticks = client.ticks().call().await.map_err(|e| format!("{e:?}"))?;
    let (ok, failed, slowest) = (
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU32::new(0)),
        Arc::new(AtomicU64::new(0)),
    );
    let (got, out_of_order) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    {
        let (got, out_of_order) = (got.clone(), out_of_order.clone());
        tokio::spawn(async move {
            let mut next = 0;
            while let Ok(tick) = ticks.recv().await {
                if tick != next {
                    out_of_order.fetch_add(1, Ordering::Relaxed);
                }
                next = tick + 1;
                got.fetch_add(1, Ordering::Relaxed);
            }
        });
    }
    {
        let (ok, failed, slowest) = (ok.clone(), failed.clone(), slowest.clone());
        let client = hub_reconnect::client::Client {
            cmd: client.cmd.clone(),
        };
        tokio::spawn(async move {
            // a: one number per call, so the device's record tells a lost or doubled call
            let mut a = 0u32;
            // the batch before is answered while this one is sent: there are calls in flight all the time
            let mut before = vec![];
            loop {
                let started = std::time::Instant::now();
                // a call waits behind every request before it: first, while the batch before is in flight
                let _ = client.emit(3).call().await;
                let mut pending = vec![];
                for _ in 0..20 {
                    a += 1;
                    match client.add(a, 1000).send().await {
                        Ok(p) => pending.push((a, p)),
                        Err(e) => {
                            eprintln!("add({a}) not sent: {e:?}");
                            failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                for (a, p) in std::mem::replace(&mut before, pending) {
                    match p.reply().await {
                        Ok(v) if v == a + 1000 => _ = ok.fetch_add(1, Ordering::Relaxed),
                        other => {
                            eprintln!("add({a}) failed: {other:?}");
                            failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                slowest.fetch_max(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        });
    }
    let say = |line: String| {
        println!("{line}");
        let _ = std::io::stdout().flush();
    };
    say("holding".into());
    loop {
        while let Ok(event) = events.try_recv() {
            match event {
                ConnectionEvent::Disconnected { reason, .. } => {
                    say(format!("disconnected {reason:?}"))
                }
                ConnectionEvent::Reconnected { gap, resumed, .. } => {
                    say(format!("reconnected {} {resumed}", gap.as_micros()))
                }
                ConnectionEvent::RouteChanged { route } => say(route_line(route, &state)),
                _ => {}
            }
        }
        say(format!(
            "state {} {} {} {} {}",
            ok.load(Ordering::Relaxed),
            failed.load(Ordering::Relaxed),
            slowest.load(Ordering::Relaxed),
            got.load(Ordering::Relaxed),
            out_of_order.load(Ordering::Relaxed)
        ));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn connection_state(
    client: &hub_reconnect::client::Client,
) -> tokio::sync::watch::Receiver<wire_weaver_client::ConnectionState> {
    client
        .cmd
        .connection_state()
        .expect("an async connect has a connection state")
}

/// `route <route> <route in the state>`: the event, then the route the connection state has.
fn route_line(
    route: wire_weaver_client::Route,
    state: &tokio::sync::watch::Receiver<wire_weaver_client::ConnectionState>,
) -> String {
    match &*state.borrow() {
        wire_weaver_client::ConnectionState::Connected { route: now, .. } => {
            format!("route {route:?} {now:?}")
        }
        other => format!("route {route:?} {other:?}"),
    }
}

async fn ensure() -> Result<(), String> {
    let hub = connect(true).await?;
    let info = hub.info().call().await.map_err(|e| format!("{e:?}"))?;
    println!("{} {}", info.hub_version, info.pid);
    Ok(())
}

async fn stop() -> Result<(), String> {
    let hub = connect(false).await?;
    hub.shutdown().call().await.map_err(|e| format!("{e:?}"))
}

/// Connects to the user's hub. With `start`, one is started when none runs.
async fn connect(start: bool) -> Result<HubClient, String> {
    let socket = ensure_running(start).await.map_err(|e| e.to_string())?;
    HubClient::config(|c| {
        c.hub_api_at(socket.display().to_string())
            .hub_reconnect(None)
    })
    .connect()
    .await
    .map_err(|e| format!("{e:#}"))
}
