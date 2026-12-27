//! `holds = false` (SRV-118): a server of an API with levels that can be held, in a firmware that takes no holds.

use crate::generated_tests::{answer, bytes, event, request};
use crate::ww_tests::{local, start_tested};
use lifecycle_api::Voltage;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::SerializeShrinkWrap;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{
    BlockingEventBuffer, BlockingEventQueue, CallContext, EventBuffer, NoopRawMutex,
    WireWeaverApiBackend,
};
use wire_weaver_cli::cmd::hold::take;
use wire_weaver_cli::cmd::lifecycle::{show, text};
use wire_weaver_client::DynResource;
use ww_client_server::dispatch::StartNotWritten;
use ww_client_server::hold::{HoldOp, HoldToken, write_hold};
use ww_client_server::{RequestKind, ResourceIndex, err_seq, resource_path};

/// The struct has no gate, and its levels no driver.
struct Bench {
    motor_enabled: bool,
    supply_voltage: [Voltage; 6],
    led_on: bool,
}

impl Bench {
    fn new() -> Self {
        Bench {
            motor_enabled: false,
            supply_voltage: [Voltage::bounded(0); 6],
            led_on: false,
        }
    }

    fn valid_indices_root_supply(&self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..6)
    }

    fn changed_motor_enabled(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

    fn changed_supply_voltage(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _index_chain: [ResourceIndex; 1],
    ) {
    }

    fn changed_led_on(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

    /// A write to the property at `path`: where it was refused.
    fn write<const N: usize>(
        &mut self,
        path: [u32; N],
        value: &impl SerializeShrinkWrap,
    ) -> Result<(), u32> {
        let data = bytes(value);
        let data = TailBytes(&data);
        answer(event(self, &request(path, RequestKind::Write { data })))
    }
}

impl WireWeaverApiBackend for Bench {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        lifecycle_api::BENCH_FULL_GID
    }
}

mod api_impl {
    // --8<-- [start:codegen]
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for super::Bench,
        server = true, no_alloc = true, use_async = false,
        property_model = "_=value_on_changed",
        holds = false,
    );
    // --8<-- [end:codegen]
}

const MOTOR: u32 = 0;
const SUPPLY: u32 = 1;
const LED: u32 = 2;

#[test]
fn a_level_that_requires_a_hold_stays_closed() {
    let mut bench = Bench::new();
    let refused = bench.write([MOTOR, 0], &true);
    assert_eq!(refused, Err(err_seq::HOLD_REQUIRED));
    assert!(!bench.motor_enabled);
    // it can still be read
    let read = event(&mut bench, &request([MOTOR, 0], RequestKind::Read));
    assert_eq!(answer(read), Ok(()));
}

/// Every element: there is no table with too few places for them.
#[test]
fn a_level_with_an_optional_hold_is_open() {
    let mut bench = Bench::new();
    let on = Voltage::bounded(3300);
    for output in [0, 5] {
        assert_eq!(bench.write([SUPPLY, output, 0], &on), Ok(()));
        assert_eq!(bench.supply_voltage[output as usize], on);
    }
    assert_eq!(bench.write([LED, 0], &true), Ok(()));
    assert!(bench.led_on);
}

/// The outputs start as the API says, the motor's too, which no host can write.
#[test]
fn the_program_writes_the_start_values() {
    let mut bench = Bench::new();
    bench.motor_enabled = true;
    bench.supply_voltage = [Voltage::bounded(3300); 6];
    bench.led_on = true;
    let (mut scratch, mut events) = ([0; 64], [0; 64]);
    let events = BlockingEventBuffer::new_blocking(&mut events);
    // --8<-- [start:start_values]
    let written = bench.write_start_values(&mut scratch, &mut events.queue(), ());
    // --8<-- [end:start_values]
    assert_eq!(written, Ok(()));
    assert!(!bench.motor_enabled);
    assert_eq!(bench.supply_voltage, [Voltage::bounded(0); 6]);
    assert!(bench.led_on, "it declares none");
}

#[test]
fn a_hold_is_refused() {
    let mut bench = Bench::new();
    let op = HoldOp::Take {
        token: HoldToken::from_random(1),
        time: None,
        who: "bench",
    };
    for at in [&[MOTOR][..], &[SUPPLY, 0]] {
        let path: Vec<_> = at.iter().flat_map(|id| resource_path([*id])).collect();
        let mut buf = [0; 64];
        let take = write_hold(&mut buf, 7, Priority::NORMAL, &path, &op).unwrap();
        let refused = event(&mut bench, take).unwrap().result.unwrap_err();
        assert!(format!("{refused:?}").contains("OperationNotSupported"));
    }
}

/// The same firmware with `std`: async, its values owned, its properties behind setters.
mod device {
    use super::*;
    use lifecycle_api::Voltage;
    use tests_common::TestProcessEventsAsync;

    pub struct Device {
        pub motor: bool,
        pub supply: [Voltage; 2],
        /// An output that can't be set.
        pub broken: Option<usize>,
    }

    impl Device {
        fn valid_indices_root_supply(&self) -> ValidIndices<'_> {
            ValidIndices::range_u32(0..2)
        }

        async fn set_motor_enabled(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            enabled: bool,
        ) -> SetResult<CommonError<'_>> {
            self.motor = enabled;
            SetResult::Set
        }

        async fn get_motor_enabled(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
        ) -> GetResult<bool, CommonError<'_>> {
            GetResult::Value(self.motor)
        }

        async fn set_supply_voltage(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            index_chain: [ResourceIndex; 1],
            voltage: Voltage,
        ) -> SetResult<CommonError<'_>> {
            let output = index_chain[0].get().0 as usize;
            if self.broken == Some(output) {
                return SetResult::Unimplemented;
            }
            self.supply[output] = voltage;
            SetResult::Set
        }

        async fn get_supply_voltage(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            index_chain: [ResourceIndex; 1],
        ) -> GetResult<Voltage, CommonError<'_>> {
            GetResult::Value(self.supply[index_chain[0].get().0 as usize])
        }

        async fn set_led_on(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            _on: bool,
        ) -> SetResult<CommonError<'_>> {
            SetResult::Unimplemented
        }

        async fn get_led_on(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
        ) -> GetResult<bool, CommonError<'_>> {
            GetResult::Unimplemented
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            lifecycle_api :: Bench for super::Device,
            server = true, no_alloc = false, use_async = true,
            holds = false,
        );
    }

    impl TestProcessEventsAsync for Device {
        type Medium = ();

        async fn process_request_from<'a>(
            &mut self,
            origin: &CallContext,
            bytes: &[u8],
            scratch: &'a mut [u8],
            out: &mut impl EventOut,
            medium: (),
        ) -> Result<&'a [u8], ShrinkWrapError> {
            self.process_request_from(origin, bytes, scratch, out, medium)
                .await
        }
    }
}

fn device() -> device::Device {
    device::Device {
        motor: true,
        supply: [Voltage::bounded(3300); 2],
        broken: None,
    }
}

async fn write_start_values(device: &mut device::Device) -> Result<(), StartNotWritten> {
    let (mut scratch, mut events) = ([0; 64], [0; 64]);
    let events = EventBuffer::<NoopRawMutex>::new(&mut events);
    device
        .write_start_values(&mut scratch, &mut events.queue(), ())
        .await
}

#[tokio::test]
async fn an_async_program_writes_the_start_values() {
    let mut device = device();
    assert_eq!(write_start_values(&mut device).await, Ok(()));
    assert!(!device.motor);
    assert_eq!(device.supply, [Voltage::bounded(0); 2]);
}

#[tokio::test]
async fn a_refused_start_value_is_named_and_the_others_are_written() {
    let mut device = device();
    device.broken = Some(0);
    let property = "supply.voltage";
    assert_eq!(
        write_start_values(&mut device).await,
        Err(StartNotWritten { property })
    );
    assert!(!device.motor);
    assert_eq!(device.supply[1], Voltage::bounded(0));
}

/// `take` is refused as by any device that knows no holds, at both kinds of level, and `ww lifecycle` says so.
#[tokio::test(start_paused = true)]
async fn the_tools_know_a_device_without_holds() {
    let test = async {
        let (_device, client) = start_tested("lifecycle-ww-none", device()).await;
        let bundle = client.device_introspect().expect("introspection");
        let root = DynResource::root(bundle.api_bundle.clone());
        for path in ["motor", "supply[0]"] {
            let level = root.walk_mounted(client.cmd(), path).await.expect(path);
            let refused = take(&level.resource, client.cmd(), "program", None).await;
            let Err(error) = refused else {
                panic!("{path}: a hold of a device without them");
            };
            assert!(
                format!("{error:#}").contains("OperationNotSupported"),
                "{path}: {error:#}"
            );
        }
        let shown = text(&show(&client, None).await.expect("show")).join("\n");
        for expected in [
            "the device knows no holds here: it refuses what needs one",
            "the device knows no holds here: it does nothing by itself",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
    };
    local(test).await;
}
