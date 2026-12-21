//! Interfaces of other crates, opened by bus name through registered [CanOpener]s.

use std::cell::RefCell;

use super::*;
use crate::ClientConfig;

thread_local! {
    /// The simulated bus the openers of these tests attach a node of
    static SIM_BUS: RefCell<Option<Bus>> = const { RefCell::new(None) };
}

// --8<-- [start:register]
/// A host's node of [SIM_BUS], attached as `name`.
fn open_sim(name: String) -> OpenFuture {
    let bus = SIM_BUS.with(|bus| bus.borrow().clone());
    Box::pin(async move {
        let Some(bus) = bus else {
            bail!("no simulated bus");
        };
        let interface = SimInterface::new(bus.attach(NodeConfig::default()), false);
        let config = CanBusConfig::new().first_counts([0; PRIORITY_LEVELS]);
        CanBus::attach(name, interface, config)
    })
}

inventory::submit! { CanOpener::new("sim_can", open_sim) }
// --8<-- [end:register]

/// Attaches the bus under another name than it was asked for.
fn open_misnamed(name: String) -> OpenFuture {
    open_sim(format!("{name} elsewhere"))
}

inventory::submit! { CanOpener::new("sim_misnamed", open_misnamed) }
inventory::submit! { CanOpener::new("sim_twice", open_sim) }
inventory::submit! { CanOpener::new("sim_twice", open_sim) }

#[test]
fn an_opener_takes_its_prefix_and_what_follows_a_separator() {
    let opener = CanOpener::new("ww_can", open_sim);
    for name in [
        "ww_can",
        "ww_can@500k",
        "ww_can:A1B2#1@1M/5M",
        "ww_can#2@125000",
    ] {
        assert!(opener.opens(name), "{name}");
    }
    for name in ["ww_canary@1M", "ww_ca", "gs_usb@500k", "can0", "xww_can@1M"] {
        assert!(!opener.opens(name), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_registered_interface_opens_by_its_bus_name_and_is_shared() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            SIM_BUS.with(|sim| *sim.borrow_mut() = Some(bus.clone()));
            let (mut events_rx, _dev) = start_device(bus.attach(NodeConfig::default()), node_id(1));

            let name = "sim_can#1@1M";
            let host = find_or_open(name).await.unwrap();
            assert_eq!(host.name(), name);
            let again = find_or_open(name).await.unwrap();
            assert!(Arc::ptr_eq(&host.shared, &again.shared), "one bus per name");

            let (cmd_tx, _host_loop) = start_host(&host, node_id(1));
            let info = connect(&cmd_tx, (0, 3)).await.result.unwrap();
            assert_eq!(info.user_api_version.crate_id, "test_api");
            assert_eq!(events_rx.recv().await, Some(LinkEvent::Up));

            // a client config naming the bus selects its node
            let config = ClientConfig::new()
                .can(name, node_id(1))
                .validate()
                .unwrap();
            let (_, cmd_rx) = mpsc::channel(1);
            let selected = try_connect(&config, &mut Some(cmd_rx)).await.unwrap();
            let Selected::Device { info, .. } = selected else {
                panic!("the node is selected");
            };
            assert_eq!(info.location, "can:sim_can#1@1M:1");
        })
        .await
}

#[tokio::test(start_paused = true)]
async fn a_bus_an_opener_attached_under_another_name_is_refused() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    SIM_BUS.with(|sim| *sim.borrow_mut() = Some(bus));
    let error = find_or_open("sim_misnamed@1M").await.err().unwrap();
    assert!(
        error
            .to_string()
            .contains("attached the CAN bus sim_misnamed@1M as"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn two_openers_of_one_name_are_refused() {
    let error = find_or_open("sim_twice@1M").await.err().unwrap();
    assert!(error.to_string().contains("two CAN openers"), "{error}");
}

#[tokio::test(start_paused = true)]
async fn a_blocking_connect_opens_a_registered_interface_on_a_multi_thread_runtime_only() {
    let config = ClientConfig::new()
        .can("sim_can@1M", node_id(1))
        .validate()
        .unwrap();
    let (_, cmd_rx) = mpsc::channel(1);
    let error = try_connect_blocking(&config, &mut Some(cmd_rx))
        .err()
        .unwrap();
    assert!(error.to_string().contains("multi-thread"), "{error}");
}
