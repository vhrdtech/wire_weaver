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

/// The adapters `sim_can` names open: one.
fn list_sim() -> ListFuture {
    Box::pin(async {
        let state = AdapterState::Opens("free".to_owned());
        let adapter = CanAdapter::new("sim_can", AdapterRate::InName, state);
        Ok(vec![adapter.product("Simulated adapter")])
    })
}

inventory::submit! { CanOpener::new("sim_can", open_sim, list_sim) }
// --8<-- [end:register]

/// Attaches the bus under another name than it was asked for.
fn open_misnamed(name: String) -> OpenFuture {
    open_sim(format!("{name} elsewhere"))
}

/// An adapter each for the prefixes whose opening fails, and a kind that can't be listed.
fn list_misnamed() -> ListFuture {
    Box::pin(async {
        let state = AdapterState::Opens("free".to_owned());
        Ok(vec![CanAdapter::new(
            "sim_misnamed",
            AdapterRate::InName,
            state,
        )])
    })
}

fn list_fails() -> ListFuture {
    Box::pin(async { bail!("no access") })
}

inventory::submit! { CanOpener::new("sim_misnamed", open_misnamed, list_misnamed) }
inventory::submit! { CanOpener::new("sim_twice", open_sim, list_fails) }
inventory::submit! { CanOpener::new("sim_twice", open_sim, list_fails) }

#[test]
fn an_opener_takes_its_prefix_and_what_follows_a_separator() {
    let opener = CanOpener::new("ww_can", open_sim, list_sim);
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

/// The registered kinds list themselves; one that fails is named and hides no other.
#[test]
fn registered_adapters_are_listed() {
    let list = list_adapters_blocking();
    let sim = list.adapters.iter().find(|a| a.name == "sim_can").unwrap();
    assert_eq!(sim.example(), "sim_can@1M");
    assert_eq!(sim.product, "Simulated adapter");
    assert!(
        list.failed.contains(&"sim_twice: no access".to_owned()),
        "{:?}",
        list.failed
    );
}

#[tokio::test]
async fn a_name_that_opens_nothing_lists_the_adapters() {
    let error = CanBus::open_named("sim_cna@500k").await.err().unwrap();
    let unknown = error.downcast_ref::<UnknownBus>().expect("an unknown bus");
    assert_eq!(unknown.closest(), Some("sim_can@500k"));
    let text = error.to_string();
    assert!(text.contains("try 'sim_can@500k'"), "{text}");
    assert!(
        text.contains("\n  sim_can@RATE  Simulated adapter, free"),
        "{text}"
    );
    for internal in ["CanBus::attach", "feature"] {
        assert!(!text.contains(internal), "{text}");
    }
}

#[tokio::test]
async fn a_blocking_connect_lists_the_adapters_too() {
    let config = ClientConfig::new()
        .can("sim_cna@1M", node_id(1))
        .validate()
        .unwrap();
    let (_, cmd_rx) = mpsc::channel(1);
    let error = try_connect_blocking(&config, &mut Some(cmd_rx))
        .err()
        .unwrap();
    assert!(error.is::<UnknownBus>(), "{error}");
}
