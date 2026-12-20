//! Batched streams end to end (API-41): plain, counted and reliable streams whose items the device collects in a
//! `ww_stream::batch::Batcher` and `poll_streams` sends as one `Series` per event; the typed client gives one item
//! per batch entry, each with its own time, or whole batches. The device runs the generated async server, the host
//! the real event loop (`tests_common`).

#[cfg(test)]
mod tests {
    mod optional_trait;

    use std::time::Duration;
    use streams_batched_api::{Frame, Sample, SampleError};
    use tests_common::TestDevice;
    use wire_weaver::prelude::*;
    use wire_weaver_client::{Cause, ItemTime, Run, StreamEvent};
    use ww_si::origins::{DeviceMicros, DeviceMillis};
    use ww_si::{TimeStep, Timed};
    use ww_stream::batch::{Batched, Plain, Scratch, scratch_bytes};
    use ww_stream::store::RamRing;
    use ww_stream::tx::{Counted, Reliable};

    /// Items per batch on the device.
    const N: usize = 8;

    mod server {
        use super::*;
        use tests_common::TestProcessEventsAsync;
        use ww_stream::batch::DEFAULT_POLICY;

        // --8<-- [start:fields]
        pub struct Server {
            pub plain_stream: Batched<Plain, Timed<Sample>, N>,
            pub counted_stream: Batched<Counted, Timed<Sample>, N>,
            pub reliable_stream: Batched<Reliable<RamRing<16384>>, Timed<Sample>, N>,
            pub frames_stream: Batched<Counted, Frame, N>,
            pub slow_stream: Batched<Plain, Timed<Sample, DeviceMillis<u16>>, N>,
            // --8<-- [end:fields]
            pub gain: i32,
            pub next_value: i32,
            pub stream_sessions: u32,
        }

        impl Server {
            pub fn new() -> Self {
                Server {
                    // --8<-- [start:new]
                    plain_stream: Batched::new(Plain::new(), DEFAULT_POLICY),
                    counted_stream: Batched::new(Counted::new(), DEFAULT_POLICY),
                    reliable_stream: Batched::new(Reliable::new(RamRing::new()), DEFAULT_POLICY),
                    frames_stream: Batched::new(Counted::new(), DEFAULT_POLICY),
                    slow_stream: Batched::new(Plain::new(), DEFAULT_POLICY),
                    // --8<-- [end:new]
                    gain: 1,
                    next_value: 0,
                    stream_sessions: 0,
                }
            }

            async fn plain(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                RpcResult::Ready(())
            }

            async fn close_plain(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

            async fn sideband_plain(
                &mut self,
                _cx: &mut Context<'_, impl EventOut>,
                _sideband: ww_client_server::StreamSideband,
            ) -> Option<ww_client_server::StreamSideband> {
                None
            }

            async fn stream_plain(&mut self) -> &mut Batched<Plain, Timed<Sample>, N> {
                &mut self.plain_stream
            }

            async fn counted(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                RpcResult::Ready(())
            }

            async fn close_counted(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

            async fn stream_counted(&mut self) -> &mut Batched<Counted, Timed<Sample>, N> {
                &mut self.counted_stream
            }

            async fn reliable(
                &mut self,
                _cx: &mut Context<'_, impl EventOut>,
                gain: i32,
            ) -> RpcResult<Result<(), wire_weaver::Error<'_, SampleError>>> {
                if gain == 0 {
                    return RpcResult::Ready(Err(SampleError::ZeroGain.into()));
                }
                self.gain = gain;
                RpcResult::Ready(Ok(()))
            }

            async fn close_reliable(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

            async fn stream_reliable(
                &mut self,
            ) -> &mut Batched<Reliable<RamRing<16384>>, Timed<Sample>, N> {
                &mut self.reliable_stream
            }

            async fn frames(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                RpcResult::Ready(())
            }

            async fn close_frames(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

            async fn stream_frames(&mut self) -> &mut Batched<Counted, Frame, N> {
                &mut self.frames_stream
            }

            async fn slow(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                RpcResult::Ready(())
            }

            async fn close_slow(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

            async fn sideband_slow(
                &mut self,
                _cx: &mut Context<'_, impl EventOut>,
                _sideband: ww_client_server::StreamSideband,
            ) -> Option<ww_client_server::StreamSideband> {
                None
            }

            async fn stream_slow(
                &mut self,
            ) -> &mut Batched<Plain, Timed<Sample, DeviceMillis<u16>>, N> {
                &mut self.slow_stream
            }

            async fn produce_slow(
                &mut self,
                _cx: &mut Context<'_, impl EventOut>,
                count: u32,
                t0: DeviceMillis<u16>,
            ) -> RpcResult<()> {
                let ser = api_impl::stream_data_ser();
                let block = (0..count as i32).map(|value| Sample { value });
                ser.slow_push_many(
                    &mut self.slow_stream,
                    t0,
                    TimeStep::<DeviceMillis<u16>>::new(1),
                    block,
                );
                self.slow_stream.batcher.flush();
                RpcResult::Ready(())
            }

            async fn produce(
                &mut self,
                _cx: &mut Context<'_, impl EventOut>,
                count: u32,
                t0_us: u32,
            ) -> RpcResult<()> {
                let ser = api_impl::stream_data_ser();
                // plain and counted as one block of regularly sampled values (t0 + k * dt, wrapping at 2^32 µs),
                // reliable and frames item by item
                // --8<-- [start:push]
                let t0 = DeviceMicros::from_raw(t0_us);
                let dt = TimeStep::<DeviceMicros<u32>>::new(40);
                let first = self.next_value;
                let block = (first..first + count as i32).map(|value| Sample { value });
                ser.plain_push_many(&mut self.plain_stream, t0, dt, block.clone());
                ser.counted_push_many(&mut self.counted_stream, t0, dt, block);
                for k in 0..count {
                    let t = DeviceMicros::from_raw(t0_us.wrapping_add(k * 40));
                    let value = self.next_value;
                    self.next_value += 1;
                    let sample = Sample {
                        value: value * self.gain,
                    };
                    ser.reliable_push(&mut self.reliable_stream, sample, t);
                    let frame = Frame {
                        number: value as u32,
                        ok: value % 3 != 0,
                    };
                    ser.frames_push(&mut self.frames_stream, frame);
                }
                // --8<-- [end:push]
                RpcResult::Ready(())
            }

            async fn flush(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
                self.plain_stream.batcher.flush();
                self.counted_stream.batcher.flush();
                self.reliable_stream.batcher.flush();
                self.frames_stream.batcher.flush();
                RpcResult::Ready(())
            }

            fn new_stream_session(&mut self) -> u32 {
                self.stream_sessions = self.stream_sessions.wrapping_add(1);
                self.stream_sessions
            }
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                streams_batched_api :: StreamsBatched for super::Server,
                server = true, no_alloc = true, use_async = true,
                method_model = "_=immediate",
                property_model = "_=get_set",
            );
        }

        impl TestProcessEventsAsync for Server {
            type Medium = ();

            async fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl EventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
                    .await
            }

            async fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) {
                // --8<-- [start:poll]
                let mut buf = [0u8; 256];
                // where a batch's items are rebuilt while it is encoded, as big as the biggest batch
                let mut scratch = Scratch::<{ scratch_bytes::<Timed<Sample>>(N) }>::new();
                _ = self
                    .poll_streams(out, now_ms, &mut buf, 4096, &mut scratch)
                    .await;
                // --8<-- [end:poll]
            }
        }
    }

    mod client {
        use wire_weaver_client::{ClientConfig, Commander, WwClient};

        pub struct Client {
            pub cmd: Commander,
        }

        impl WwClient for Client {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }

            fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                Ok(Self { cmd })
            }
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                streams_batched_api :: StreamsBatched for super::Client,
                client = "std_client",
                impl_local_trait = "streams_batched_api::Batched",
            );
        }
    }

    use client::Client;

    const WAIT: Duration = Duration::from_secs(2);

    fn start(path: &str) -> TestDevice {
        let _ = tracing_subscriber::fmt::try_init();
        tests_common::start_device_async(
            path,
            server::Server::new(),
            streams_batched_api::STREAMS_BATCHED_FULL_GID,
            streams_batched_api::STREAMS_BATCHED_WIRE_VERSION,
            tests_common::api!(server::api_impl),
        )
    }

    async fn connect(device: &TestDevice) -> Client {
        Client::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect")
    }

    async fn next<T: DeserializeShrinkWrapOwned, Tf: ItemTime>(
        s: &mut wire_weaver_client::PositionedStream<T, Tf>,
    ) -> StreamEvent<T, Tf> {
        let r = tokio::time::timeout(WAIT, s.recv_event()).await;
        r.expect("an event in time").expect("stream open")
    }

    /// Device time of the `k`-th sample from `t0_us`, as the host unwraps it.
    fn t_of(t0_us: u32, k: u64) -> Option<DeviceMicros<u64>> {
        Some(DeviceMicros::from_raw(t0_us as u64 + k * 40))
    }

    /// `<name>_push_many` stamps a block `t0 + k * dt` exactly, wrapping like the device clock: the step is in the
    /// type, so it can't be a fraction of `t0`'s.
    #[test]
    fn push_many_stamps_a_block() {
        let ser = server::api_impl::stream_data_ser();
        let mut stream =
            Batched::<Plain, Timed<Sample>, N>::new(Plain::new(), ww_stream::batch::DEFAULT_POLICY);
        let block = (0..3).map(|value| Sample { value });
        let (_, lost) = ser.plain_push_many(
            &mut stream,
            DeviceMicros::from_raw(u32::MAX - 39),
            TimeStep::<DeviceMicros<u32>>::new(40),
            block,
        );
        assert_eq!((lost, stream.batcher.filling()), (0, 3));
    }

    /// Items one by one with their positions and own times, across batches sealed full, by a flush and by age; the
    /// device clock wraps in the middle and the host unwraps it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn counted_items_with_their_times() {
        let device = start("streams_batched/counted");
        let client = connect(&device).await;
        // --8<-- [start:open]
        let mut counted = client
            .counted()
            .max_age(Duration::from_millis(5))
            .call()
            .await
            .unwrap();
        // --8<-- [end:open]
        let t0 = u32::MAX - 200;
        // one full batch of 8, the other 2 go out once they are 5 ms old
        client.produce(10, t0).call().await.unwrap();
        for k in 0..10u64 {
            match next(&mut counted).await {
                StreamEvent::Item {
                    pos,
                    units,
                    t,
                    run,
                    value,
                    ..
                } => {
                    assert_eq!((pos, units, run), (k, 1, Run::Live));
                    assert_eq!(t, t_of(t0, k), "item {k}");
                    assert_eq!(value, Sample { value: k as i32 });
                }
                ev => panic!("{ev:?}"),
            }
        }
        assert_eq!(counted.stats().received, 10);

        // whole batches: 8 sealed full, then 3 by age; the clock goes on
        client
            .produce(11, t0.wrapping_add(400))
            .call()
            .await
            .unwrap();
        // --8<-- [start:recv_batch]
        let batch = tokio::time::timeout(WAIT, counted.recv_batch())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((batch.pos, batch.items.len()), (10, 8));
        // --8<-- [end:recv_batch]
        assert_eq!(batch.items[0].value, Sample { value: 10 });
        assert_eq!(batch.items[7].t, t_of(t0, 17));
        // a batch taken in part: the rest of it
        assert!(matches!(
            next(&mut counted).await,
            StreamEvent::Item { pos: 18, .. }
        ));
        let batch = tokio::time::timeout(WAIT, counted.recv_batch())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((batch.pos, batch.items.len()), (19, 2));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reliable_result_and_items() {
        let device = start("streams_batched/reliable");
        let client = connect(&device).await;
        let r = client.reliable(0).call().await.unwrap();
        assert!(matches!(r, Err(SampleError::ZeroGain)), "{:?}", r.err());

        let ((), mut reliable) = client
            .reliable(3)
            .max_age(Duration::from_millis(5))
            .call()
            .await
            .unwrap()
            .unwrap();
        // in one request, with no event loop turn in between: the first batch of 8 is sealed, the second can't be
        // (the first isn't encoded yet) and is lost, the last 4 go out once they are 5 ms old
        client.produce(20, 0).call().await.unwrap();
        let mut got = vec![];
        while got.len() < 13 {
            got.push(next(&mut reliable).await);
        }
        for (i, ev) in got.into_iter().enumerate() {
            let k = if i < 8 { i as u64 } else { i as u64 + 7 };
            match ev {
                StreamEvent::Gap {
                    at, units, cause, ..
                } if i == 8 => assert_eq!((at, units, cause), (8, 8, Cause::Device)),
                StreamEvent::Item {
                    pos,
                    units,
                    t,
                    value,
                    ..
                } => {
                    assert_eq!((pos, units), (k, 1));
                    assert_eq!(t, t_of(0, k));
                    assert_eq!(
                        value,
                        Sample {
                            value: 3 * k as i32
                        }
                    );
                }
                ev => panic!("{i}: {ev:?}"),
            }
        }
        let status = client.reliable_status().read().await.unwrap();
        assert!(status.open);
        assert_eq!(status.next.0, 20);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn plain_values_and_batches() {
        let device = start("streams_batched/plain");
        let client = connect(&device).await;
        let mut plain = client.plain().call().await.unwrap();
        // the device's u32 µs clock wraps in the first batch, the host counts on into the second one
        client.produce(3, u32::MAX - 50).call().await.unwrap();
        client.flush().call().await.unwrap();
        for k in 0..3 {
            let v = tokio::time::timeout(WAIT, plain.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(v, Sample { value: k });
        }
        client.produce(2, 900).call().await.unwrap();
        client.flush().call().await.unwrap();
        let batch = tokio::time::timeout(WAIT, plain.recv_batch())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].t, Some(DeviceMicros::from_raw((1u64 << 32) + 900)));
        assert_eq!(batch[1].t, Some(DeviceMicros::from_raw((1u64 << 32) + 940)));
        assert_eq!(batch[1].value, Sample { value: 4 });
    }

    /// The local trait (CLT-77): the plain timed stream's items with their times, the counted one's with their
    /// positions after its session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn batched_streams_through_the_local_trait() {
        use futures_lite::StreamExt;
        use streams_batched_api::Batched as Local;
        use wire_weaver::stream::{Positioned, Run};

        let device = start("streams_batched/local_trait");
        let client = connect(&device).await;
        let cx = wire_weaver::CallContext::local();
        let mut plain = Local::plain(&client, &cx).await.unwrap();
        let mut counted = Local::counted(&client, &cx).await.unwrap();
        let first = tokio::time::timeout(WAIT, counted.next()).await.unwrap();
        assert!(
            matches!(first, Some(Ok(Positioned::Session(_)))),
            "{first:?}"
        );
        client.produce(3, 100).call().await.unwrap();
        client.flush().call().await.unwrap();
        for k in 0..3 {
            let item = tokio::time::timeout(WAIT, plain.next()).await.unwrap();
            let item = item.expect("open").expect("no error");
            assert_eq!(item.value, Sample { value: k });
            assert_eq!(Some(item.t), t_of(100, k as u64));
        }
        for k in 0..3u64 {
            let item = tokio::time::timeout(WAIT, counted.next()).await.unwrap();
            match item.expect("open").expect("no error") {
                Positioned::Item {
                    pos, t, run, value, ..
                } => {
                    assert_eq!((pos, run, t), (k, Run::Live, t_of(100, k)));
                    assert_eq!(value, Sample { value: k as i32 });
                }
                other => panic!("an item, not {other:?}"),
            }
        }
    }

    /// By path a batched counted stream gives the entries of a device's batches one by one, each as its `Timed`
    /// value with the full time, from the client and from the trait's dispatch (CLT-89).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn batched_streams_by_path_give_each_entry() {
        use futures_lite::StreamExt;
        use wire_weaver::by_path::{ByPath, PathOp};
        use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
        use wire_weaver::stream::{Positioned, Run, Timed};

        let device = start("streams_batched/by_path");
        let client = connect(&device).await;
        let cmd = client.cmd.clone();
        let api = cmd.api().expect("the API is known");
        let mut items = api.root.items.iter();
        let counted = items.find(|i| i.ident == "counted").expect("an item");
        let entry_ty = counted
            .kind
            .as_stream_fn()
            .unwrap()
            .path_item_ty(&api)
            .unwrap();
        let counted = counted.id.0;
        // an untimed batched stream's entry is its item type
        let frames = api.root.items.iter().find(|i| i.ident == "frames").unwrap();
        let frames = frames.kind.as_stream_fn().unwrap();
        assert_eq!(&frames.path_item_ty(&api).unwrap(), frames.ty);
        let client = std::sync::Arc::new(client);
        let trait_side: std::sync::Arc<dyn streams_batched_api::BatchedDyn> = client.clone();
        let local = streams_batched_api::BatchedByPath::new(trait_side);
        let cx = wire_weaver::CallContext::local();
        let backends: [&dyn ByPath; 2] = [&cmd, &local];
        // a connection has a stream open once: one backend after the other
        for (backend, by_path) in backends.into_iter().enumerate() {
            let answer = by_path.request(&cx, &[counted], PathOp::Open(vec![])).await;
            let mut items = answer.unwrap().into_positioned().unwrap();
            let first = tokio::time::timeout(WAIT, items.next()).await.unwrap();
            let Some(Ok(Positioned::Session(session))) = first else {
                panic!("backend {backend}: a session, not {first:?}");
            };
            client.produce(3, 100).call().await.unwrap();
            client.flush().call().await.unwrap();
            for k in 0..3u64 {
                let item = tokio::time::timeout(WAIT, items.next()).await.unwrap();
                let item = item.expect("open").expect("no error");
                let Positioned::Item {
                    pos, t, run, value, ..
                } = item
                else {
                    panic!("backend {backend}: an item, not {item:?}");
                };
                assert_eq!((pos, t, run), (session.live_from + k, None, Run::Live));
                // the model tells what the entry is: the stream's `Timed` with the full time
                let dynamic =
                    wire_weaver::ww_self::ValueOwned::des_shrink_wrap_dyn(&value, &entry_ty, &api)
                        .unwrap();
                let value =
                    Timed::<Sample, DeviceMicros<u64>>::from_ww_bytes_owned(&value).unwrap();
                let wire_weaver::ww_self::ValueOwned::Struct {
                    fields: wire_weaver::ww_self::FieldsValueOwned::Named(fields),
                } = dynamic
                else {
                    panic!("backend {backend}: a struct, not {dynamic:?}");
                };
                assert_eq!(fields[0].0, "t");
                assert_eq!(
                    fields[0].1,
                    wire_weaver::ww_self::ValueOwned::Numeric(value.t.raw().into())
                );
                assert_eq!(Some(value.t), t_of(100, k));
                // the device counts its samples on across both opens
                assert_eq!(value.value.value as u64, 3 * backend as u64 + k);
            }
        }
    }

    /// `batched(time = DeviceMillis<u16>)` (API-61): the device's u16 ms clock wraps every 65.5 s, the host hands
    /// out the full point, a `DeviceMillis<u64>`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_stream_in_millis() {
        let device = start("streams_batched/slow");
        let client = connect(&device).await;
        let mut slow = client.slow().call().await.unwrap();
        client
            .produce_slow(4, DeviceMillis::from_raw(u16::MAX - 1))
            .call()
            .await
            .unwrap();
        let batch = tokio::time::timeout(WAIT, slow.recv_batch())
            .await
            .unwrap()
            .unwrap();
        let times: Vec<Option<DeviceMillis<u64>>> = batch.iter().map(|item| item.t).collect();
        let expected: Vec<_> = (0..4)
            .map(|k| Some(DeviceMillis::from_raw(u16::MAX as u64 - 1 + k)))
            .collect();
        assert_eq!(times, expected);
        assert_eq!(batch[3].value, Sample { value: 3 });
    }

    /// `batched(untimed)`: items without a time column.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn untimed_frames() {
        let device = start("streams_batched/untimed");
        let client = connect(&device).await;
        let mut frames = client.frames().call().await.unwrap();
        client.produce(4, 0).call().await.unwrap();
        client.flush().call().await.unwrap();
        for k in 0..4u32 {
            match next(&mut frames).await {
                StreamEvent::Item { pos, t, value, .. } => {
                    assert_eq!((pos, t), (k as u64, None));
                    assert_eq!(
                        value,
                        Frame {
                            number: k,
                            ok: k % 3 != 0
                        }
                    );
                }
                ev => panic!("{ev:?}"),
            }
        }
    }

    /// The same streams through the dynamic client (`wire_weaver_client::DynResource`, API-41's biggest untested
    /// gap at the point this module was added): `DynStream`/`DynPositionedStream` decode a batched event into
    /// items with their own unwrapped time, same as the typed client above. `max_age` isn't exposed by
    /// [wire_weaver_client::DynResource::positioned_stream] yet (CLT-23-adjacent), so a partial batch is sealed by
    /// calling `flush` instead of waiting for it to age out; which trigger seals it doesn't change the event
    /// sequence that follows.
    mod dyn_client {
        use super::*;
        use std::path::Path;
        use ww_si::Second;

        /// [t_of] as the dynamic client gives it: a `Second` in the point's step.
        fn dyn_t_of(t0_us: u32, k: u64) -> Option<Second> {
            Some(Second::micro(t0_us as u64 + k * 40))
        }
        use std::sync::Arc;
        use wire_weaver_client::ww_numeric::NumericValue as N;
        use wire_weaver_client::ww_self::{
            ApiBundleOwned, FieldsKind, FieldsValueOwned, SeriesColumn, ValueOwned,
        };
        use wire_weaver_client::{
            AckMode, ClientConfig, DynClient, DynResource, DynResourceKind, DynStreamOpen,
        };

        /// A loaded API bundle keeps generics as an uninstantiated `Instance` (`Timed<Sample>` for the timed
        /// streams below): `ww_self::generics::prepare` is what a device-introspected bundle already went
        /// through, resolving them into the concrete types a batched stream's decode needs.
        fn bundle() -> Arc<ApiBundleOwned> {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../streams_batched_api");
            let mut bundle =
                wire_weaver_core::load(&path, Some("StreamsBatched".into()), false).unwrap();
            wire_weaver_client::ww_self::generics::prepare(&mut bundle).unwrap();
            Arc::new(bundle)
        }

        async fn connect(device: &TestDevice) -> DynClient {
            DynClient::from_config(
                ClientConfig::new()
                    .in_process_path(device.path())
                    .resolver(tests_common::resolver()),
            )
            .connect()
            .await
            .expect("connect")
        }

        fn num(n: N) -> ValueOwned {
            ValueOwned::Numeric(n)
        }

        fn field<'a>(v: &'a ValueOwned, name: &str) -> &'a ValueOwned {
            let ValueOwned::Struct {
                fields: FieldsValueOwned::Named(fields),
            } = v
            else {
                panic!("expected a struct, got {v:?}")
            };
            &fields
                .iter()
                .find(|(n, _)| n == name)
                .unwrap_or_else(|| panic!("no field '{name}' in {v:?}"))
                .1
        }

        fn sample_value(v: &ValueOwned) -> i32 {
            match field(v, "value") {
                ValueOwned::Numeric(N::I32(x)) => *x,
                other => panic!("expected an I32, got {other:?}"),
            }
        }

        fn frame_fields(v: &ValueOwned) -> (u32, bool) {
            let number = match field(v, "number") {
                ValueOwned::Numeric(N::U32(x)) => *x,
                other => panic!("expected a U32, got {other:?}"),
            };
            let ok = match field(v, "ok") {
                ValueOwned::Bool(b) => *b,
                other => panic!("expected a Bool, got {other:?}"),
            };
            (number, ok)
        }

        /// An entry by path decodes with `path_item_ty` whether or not the bundle went through
        /// `generics::prepare`: without it `Timed<Sample, Tm>` is still an instance of its definition (CLT-89).
        #[test]
        fn an_entry_type_takes_its_arguments_in_any_bundle() {
            use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned as _;
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../streams_batched_api");
            let loaded =
                wire_weaver_core::load(&path, Some("StreamsBatched".into()), false).unwrap();
            let entry = wire_weaver::stream::Timed::new(t_of(0, 2).unwrap(), Sample { value: -7 });
            let bytes = entry.to_ww_bytes_owned().unwrap();
            for bundle in [loaded, (*bundle()).clone()] {
                let stream = bundle
                    .root
                    .items
                    .iter()
                    .find(|i| i.ident == "plain")
                    .unwrap();
                let stream = stream.kind.as_stream_fn().unwrap();
                let ty = stream.path_item_ty(&bundle).unwrap();
                let value = ValueOwned::des_shrink_wrap_dyn(&bytes, &ty, &bundle).unwrap();
                assert_eq!(field(&value, "t"), &num(N::U64(80)));
                assert_eq!(sample_value(field(&value, "value")), -7);
            }
        }

        /// Plain batched timed stream (`DynStream`): items and a whole batch, the device clock wraps mid-stream,
        /// see [super::plain_values_and_batches].
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn plain_values_and_batches() {
            let device = start("streams_batched/dyn_plain");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let mut plain = root.child("plain").unwrap().stream(cmd).await.unwrap();

            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(3)), num(N::U32(u32::MAX - 50))])
                .await
                .unwrap();
            root.child("flush").unwrap().call(cmd, &[]).await.unwrap();
            for k in 0..3i32 {
                let v = tokio::time::timeout(WAIT, plain.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(sample_value(&v), k);
            }

            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(2)), num(N::U32(900))])
                .await
                .unwrap();
            root.child("flush").unwrap().call(cmd, &[]).await.unwrap();
            let batch = tokio::time::timeout(WAIT, plain.recv_batch())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(batch.len(), 2);
            assert_eq!(batch[0].t, Some(Second::micro((1u64 << 32) + 900)));
            assert_eq!(batch[1].t, Some(Second::micro((1u64 << 32) + 940)));
            assert_eq!(sample_value(&batch[1].value), 4);
        }

        /// A transparent `Point` as a value: its one field, `coord`, the `Fixed` it wraps, and that one's `value`.
        fn point(n: N) -> ValueOwned {
            let named = |name: &str, v: ValueOwned| ValueOwned::Struct {
                fields: FieldsValueOwned::Named(vec![(name.into(), v)]),
            };
            named("coord", named("value", num(n)))
        }

        /// `batched(time = DeviceMillis<u16>)` (API-61) in the dynamic client: the u16 ms point unwrapped across its
        /// wrap and handed on as a `Second` in ms, see [super::slow_stream_in_millis].
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn slow_stream_in_millis() {
            let device = start("streams_batched/dyn_slow");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let mut slow = root.child("slow").unwrap().stream(cmd).await.unwrap();
            root.child("produce_slow")
                .unwrap()
                .call(cmd, &[num(N::U32(4)), point(N::U16(u16::MAX - 1))])
                .await
                .unwrap();
            let batch = tokio::time::timeout(WAIT, slow.recv_batch())
                .await
                .unwrap()
                .unwrap();
            let times: Vec<Option<Second>> = batch.iter().map(|item| item.t).collect();
            let expected: Vec<_> = (0..4)
                .map(|k| Some(Second::milli(u16::MAX as u64 - 1 + k)))
                .collect();
            assert_eq!(times, expected);
            assert_eq!(sample_value(&batch[3].value), 3);
        }

        /// Counted batched timed stream (`DynPositionedStream`): items with their positions and times across a
        /// batch sealed full and one sealed in part, the device clock wraps mid-stream, see
        /// [super::counted_items_with_their_times].
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn counted_items_with_their_times() {
            let device = start("streams_batched/dyn_counted");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let DynStreamOpen::Open { stream, .. } = root
                .child("counted")
                .unwrap()
                .positioned_stream(cmd, &[], AckMode::OnReceive, None)
                .await
                .unwrap()
            else {
                panic!("rejected")
            };
            let mut counted = *stream;

            let t0 = u32::MAX - 200;
            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(10)), num(N::U32(t0))])
                .await
                .unwrap();
            for k in 0..10u64 {
                match tokio::time::timeout(WAIT, counted.recv_event())
                    .await
                    .unwrap()
                    .unwrap()
                {
                    StreamEvent::Item {
                        pos,
                        units,
                        t,
                        run,
                        value,
                        ..
                    } => {
                        assert_eq!((pos, units, run), (k, 1, Run::Live));
                        assert_eq!(t, dyn_t_of(t0, k), "item {k}");
                        assert_eq!(sample_value(&value), k as i32);
                    }
                    ev => panic!("{ev:?}"),
                }
            }

            // whole batches: 8 sealed full, then 3 sealed by flush; the clock goes on. `flush` has to wait for
            // the full batch to be taken first: calling it while that batch is still sealed and undrained would
            // lose the filling one instead (`Seal::Lost`, see `ww_stream::batch`), not report it as a gap.
            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(11)), num(N::U32(t0.wrapping_add(400)))])
                .await
                .unwrap();
            let batch = tokio::time::timeout(WAIT, counted.recv_batch())
                .await
                .unwrap()
                .unwrap();
            assert_eq!((batch.pos, batch.items.len()), (10, 8));
            assert_eq!(sample_value(&batch.items[0].value), 10);
            assert_eq!(batch.items[7].t, dyn_t_of(t0, 17));
            root.child("flush").unwrap().call(cmd, &[]).await.unwrap();
            // a batch taken in part: the rest of it
            assert!(matches!(
                tokio::time::timeout(WAIT, counted.recv_event())
                    .await
                    .unwrap()
                    .unwrap(),
                StreamEvent::Item { pos: 18, .. }
            ));
            let batch = tokio::time::timeout(WAIT, counted.recv_batch())
                .await
                .unwrap()
                .unwrap();
            assert_eq!((batch.pos, batch.items.len()), (19, 2));
        }

        /// Reliable batched timed stream, opened through a stream function with an argument and a `Result`
        /// (`DynResource::positioned_stream`): the rejection, and items across a batch sealed full, one lost
        /// (the device can't encode a second full batch within the same request) and one sealed by flush, see
        /// [super::reliable_result_and_items].
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn reliable_result_and_items() {
            let device = start("streams_batched/dyn_reliable");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let reliable_res = root.child("reliable").unwrap();

            let rejected = reliable_res
                .positioned_stream(cmd, &[num(N::I32(0))], AckMode::OnReceive, None)
                .await
                .unwrap();
            let DynStreamOpen::Rejected(err) = rejected else {
                panic!("expected a rejection, got an open stream")
            };
            assert_eq!(
                err,
                ValueOwned::Enum {
                    variant: "ZeroGain".into(),
                    fields: FieldsValueOwned::Unit,
                }
            );

            let open = reliable_res
                .positioned_stream(cmd, &[num(N::I32(3))], AckMode::OnReceive, None)
                .await
                .unwrap();
            let DynStreamOpen::Open { stream, .. } = open else {
                panic!("expected an open stream, got a rejection")
            };
            let mut reliable = *stream;

            // in one request, with no event loop turn in between: the first batch of 8 is sealed, the second
            // can't be (the first isn't encoded yet) and is lost, the last 4 are sealed by flush. `flush` has to
            // wait for the first batch to be taken (received here) first, same reasoning as the `counted` test
            // above: calling it earlier could lose the filling batch too (`Seal::Lost`, not a gap).
            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(20)), num(N::U32(0))])
                .await
                .unwrap();
            let mut got = vec![];
            while got.len() < 8 {
                got.push(
                    tokio::time::timeout(WAIT, reliable.recv_event())
                        .await
                        .unwrap()
                        .unwrap(),
                );
            }
            root.child("flush").unwrap().call(cmd, &[]).await.unwrap();
            while got.len() < 13 {
                got.push(
                    tokio::time::timeout(WAIT, reliable.recv_event())
                        .await
                        .unwrap()
                        .unwrap(),
                );
            }
            for (i, ev) in got.into_iter().enumerate() {
                let k = if i < 8 { i as u64 } else { i as u64 + 7 };
                match ev {
                    StreamEvent::Gap {
                        at, units, cause, ..
                    } if i == 8 => assert_eq!((at, units, cause), (8, 8, Cause::Device)),
                    StreamEvent::Item {
                        pos,
                        units,
                        t,
                        value,
                        ..
                    } => {
                        assert_eq!((pos, units), (k, 1));
                        assert_eq!(t, dyn_t_of(0, k));
                        assert_eq!(sample_value(&value), 3 * k as i32);
                    }
                    ev => panic!("{i}: {ev:?}"),
                }
            }
        }

        /// `batched(untimed)` through `DynPositionedStream`: items without a time column, see
        /// [super::untimed_frames].
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn untimed_frames() {
            let device = start("streams_batched/dyn_untimed");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let DynStreamOpen::Open { stream, .. } = root
                .child("frames")
                .unwrap()
                .positioned_stream(cmd, &[], AckMode::OnReceive, None)
                .await
                .unwrap()
            else {
                panic!("rejected")
            };
            let mut frames = *stream;

            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(4)), num(N::U32(0))])
                .await
                .unwrap();
            root.child("flush").unwrap().call(cmd, &[]).await.unwrap();
            for k in 0..4u32 {
                match tokio::time::timeout(WAIT, frames.recv_event())
                    .await
                    .unwrap()
                    .unwrap()
                {
                    StreamEvent::Item { pos, t, value, .. } => {
                        assert_eq!((pos, t), (k as u64, None));
                        assert_eq!(frame_fields(&value), (k, k % 3 != 0));
                    }
                    ev => panic!("{ev:?}"),
                }
            }
        }

        /// A batch's items pivoted into numpy-style columns (API-41): `SeriesColumn::from_items`, the function
        /// `wire_weaver_py`'s `recv_batch()` uses to give whole batches without a per-item Python conversion, over
        /// real items decoded off the wire (`ww_self::fuzz_series`'s `check_items` already covers the pivot itself
        /// against random items; this is the one piece of it that goes through a real batched stream).
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn counted_batch_as_columns() {
            let device = start("streams_batched/dyn_counted_columns");
            let client = connect(&device).await;
            let cmd = client.cmd();
            let root = DynResource::root(bundle());
            let counted_res = root.child("counted").unwrap();
            let ty = match counted_res.kind().unwrap() {
                DynResourceKind::Stream { ty, .. } => ty.clone(),
                other => panic!("{other:?}"),
            };
            let DynStreamOpen::Open { stream, .. } = counted_res
                .positioned_stream(cmd, &[], AckMode::OnReceive, None)
                .await
                .unwrap()
            else {
                panic!("rejected")
            };
            let mut counted = *stream;

            root.child("produce")
                .unwrap()
                .call(cmd, &[num(N::U32(8)), num(N::U32(0))])
                .await
                .unwrap();
            let batch = tokio::time::timeout(WAIT, counted.recv_batch())
                .await
                .unwrap()
                .unwrap();
            let values: Vec<ValueOwned> = batch.items.iter().map(|i| i.value.clone()).collect();
            let columns = SeriesColumn::from_items(&values, &ty, root.bundle()).unwrap();
            let SeriesColumn::Fields { kind, len, fields } = columns else {
                panic!("{columns:?}")
            };
            assert_eq!(kind, FieldsKind::Named);
            assert_eq!(len, 8);
            assert_eq!(fields.len(), 1);
            let (name, column) = &fields[0];
            assert_eq!(name, "value");
            let SeriesColumn::Leaf(leaf_values) = column else {
                panic!("{column:?}")
            };
            let got: Vec<i32> = leaf_values
                .iter()
                .map(|v| match v {
                    ValueOwned::Numeric(N::I32(x)) => *x,
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(got, (0..8).collect::<Vec<i32>>());
        }
    }
}
