//! Tests of `streams_api`'s basic stream and sink dispatch: plain streams and sinks, user-defined item types,
//! an array of streams, and sideband values.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use streams_api::Point;
    use tests_common::TestDevice;
    use wire_weaver::prelude::*;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use wire_weaver_client::{Error, StreamError, TypedStreamEvent};
    use ww_client_server::{Event, EventKind, StreamSideband};

    #[derive(Default)]
    struct SharedTestData {
        /// (resource, sideband) received by the device, in order
        sideband: Vec<(String, StreamSideband)>,
        plain_sink: Vec<u8>,
        user_sink: Vec<Point>,
        bytes_sink: Vec<Vec<u8>>,
        /// Reply to a sideband command with the same command, shared by both servers of the `Twin`
        ack_sideband: Arc<AtomicBool>,
    }

    /// Same handlers for both servers, they only differ in `no_alloc` (API-21): no handler takes or gives a type
    /// that borrows
    macro_rules! handlers {
        () => {
            fn record(&mut self, name: &str, sideband: StreamSideband) -> Option<StreamSideband> {
                let mut data = self.data.lock().unwrap();
                data.sideband.push((name.to_string(), sideband));
                data.ack_sideband
                    .load(Ordering::Relaxed)
                    .then_some(sideband)
            }

            fn sideband_plain_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("plain_stream", sideband)
            }

            fn plain_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.record("plain_stream", StreamSideband::Open);
                Ready(())
            }

            fn close_plain_stream(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.record("plain_stream", StreamSideband::Close);
            }

            fn vec_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.record("vec_stream", StreamSideband::Open);
                Ready(())
            }

            fn close_vec_stream(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.record("vec_stream", StreamSideband::Close);
            }

            fn sideband_char_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("char_stream", sideband)
            }

            fn char_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.record("char_stream", StreamSideband::Open);
                Ready(())
            }

            fn close_char_stream(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.record("char_stream", StreamSideband::Close);
            }

            fn array_of_streams(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
            ) -> RpcResult<()> {
                self.record(
                    &format!("array_of_streams[{}]", index_chain[0].get().0),
                    StreamSideband::Open,
                );
                Ready(())
            }

            fn close_array_of_streams(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
            ) {
                self.record(
                    &format!("array_of_streams[{}]", index_chain[0].get().0),
                    StreamSideband::Close,
                );
            }

            fn odd_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.record("odd_stream", StreamSideband::Open);
                Ready(())
            }

            fn close_odd_stream(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.record("odd_stream", StreamSideband::Close);
            }

            fn user_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
            ) -> RpcResult<()> {
                self.record("user_stream", StreamSideband::Open);
                Ready(())
            }

            fn close_user_stream(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
                self.record("user_stream", StreamSideband::Close);
            }

            fn sideband_plain_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("plain_sink", sideband)
            }

            fn write_plain_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: u8,
            ) {
                self.data.lock().unwrap().plain_sink.push(value);
            }

            fn sideband_vec_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("vec_stream", sideband)
            }

            fn valid_indices_root_array_of_streams(&mut self) -> ValidIndices<'_> {
                ValidIndices::range_u32(0..4)
            }

            fn sideband_array_of_streams(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                index_chain: [ww_client_server::ResourceIndex; 1],
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record(
                    &format!("array_of_streams[{}]", index_chain[0].get().0),
                    sideband,
                )
            }

            fn finish(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
                Ready(())
            }

            fn emit(
                &mut self,
                cx: &mut Context<'_, impl BlockingEventOut>,
                count: u8,
            ) -> RpcResult<u8> {
                let ser = api_impl::stream_data_ser();
                ser.array_of_streams_send_blocking(1, &[0xAB, 0xCD], cx)
                    .unwrap();
                let mut sent = 0;
                for i in 0..count {
                    let point = Point {
                        x: i as i16,
                        y: -(i as i16),
                    };
                    if ser.user_stream_send_blocking(&point, cx).is_err() {
                        break;
                    }
                    sent += 1;
                }
                Ready(sent)
            }

            fn sink_sideband(
                &mut self,
                cx: &mut Context<'_, impl BlockingEventOut>,
                user: u32,
            ) -> RpcResult<()> {
                api_impl::stream_data_ser()
                    .user_sink_sideband_send_blocking(StreamSideband::User(UNib32(user)), cx)
                    .unwrap();
                Ready(())
            }

            fn sideband_odd_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("odd_stream", sideband)
            }

            fn sideband_user_stream(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("user_stream", sideband)
            }

            fn sideband_user_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("user_sink", sideband)
            }

            fn write_user_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                value: Point,
            ) {
                self.data.lock().unwrap().user_sink.push(value);
            }

            fn sideband_bytes_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                self.record("bytes_sink", sideband)
            }

            fn write_bytes_sink(
                &mut self,
                _cx: &mut Context<'_, impl BlockingEventOut>,
                data: &shrink_wrap::tail_bytes::TailBytes<'_>,
            ) {
                self.data.lock().unwrap().bytes_sink.push(data.0.to_vec());
            }
        };
    }

    mod no_std_sync_server {
        use super::*;
        use tests_common::TestProcessEvents;

        pub struct NoStdSyncServer {
            pub data: Arc<Mutex<SharedTestData>>,
        }

        impl NoStdSyncServer {
            handlers!();
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                streams_api :: Streams for super::NoStdSyncServer,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
            );
        }

        impl TestProcessEvents for NoStdSyncServer {
            type Medium = ();

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    /// The same API served with `no_alloc = false` (API-21). Tests run against it, with [no_std_sync_server] as the
    /// reference it must match byte for byte (`tests_common::Twin`).
    mod alloc_server {
        use super::*;
        use tests_common::TestProcessEvents;

        pub struct AllocServer {
            pub data: Arc<Mutex<SharedTestData>>,
        }

        impl AllocServer {
            handlers!();
        }

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                streams_api :: Streams for super::AllocServer,
                server = true, no_alloc = false, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
            );
        }

        impl TestProcessEvents for AllocServer {
            type Medium = ();

            fn process_request_from<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                bytes: &[u8],
                scratch: &'a mut [u8],
                out: &mut impl BlockingEventOut,
                medium: (),
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, bytes, scratch, out, medium)
            }
        }
    }

    mod std_client {
        use wire_weaver_client::{ClientConfig, Commander, WwClient};

        pub struct StdClient {
            pub cmd: Commander,
        }

        impl WwClient for StdClient {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }

            fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
                Ok(Self { cmd })
            }
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                streams_api :: Streams for super::StdClient,
                client = "std_client",
            );
        }
    }

    use no_std_sync_server::api_impl::stream_data_ser;
    use std_client::StdClient;

    fn start(path: &str) -> (TestDevice, Arc<Mutex<SharedTestData>>) {
        let _ = tracing_subscriber::fmt::try_init();
        let data = Arc::new(Mutex::new(SharedTestData::default()));
        // the alloc server answers, the no_alloc one with its own state must give the same bytes (API-21)
        let server = tests_common::Twin {
            a: alloc_server::AllocServer { data: data.clone() },
            b: no_std_sync_server::NoStdSyncServer {
                data: Arc::new(Mutex::new(SharedTestData {
                    ack_sideband: data.lock().unwrap().ack_sideband.clone(),
                    ..Default::default()
                })),
            },
        };
        let device = tests_common::start_device(
            path,
            server,
            streams_api::STREAMS_FULL_GID,
            streams_api::STREAMS_WIRE_VERSION,
            tests_common::api!(alloc_server::api_impl),
        );
        (device, data)
    }

    async fn connect(device: &TestDevice) -> StdClient {
        StdClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect")
    }

    /// Only one request can wait for an answer at a time, a request still holding the seq makes the next one fail
    async fn connect_one_seq(device: &TestDevice) -> StdClient {
        StdClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
                .max_seq(1)
        })
        .connect()
        .await
        .expect("connect")
    }

    /// Call until the seq is free again, the device answered the previous request then
    async fn seq_released(client: &StdClient) {
        let start = std::time::Instant::now();
        while client.finish().call().await.is_err() {
            assert!(
                start.elapsed() < Duration::from_millis(500),
                "seq is still held by the previous request"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    fn connect_blocking(device: &TestDevice) -> StdClient {
        StdClient::config(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect_blocking()
        .expect("connect")
    }

    /// Stream sideband event from the device, not in response to a request
    fn sideband_event(path: &[u32], sideband: StreamSideband) -> Vec<u8> {
        let path: Vec<ww_client_server::ResourceIndex> = path
            .iter()
            .map(|p| ww_client_server::ResourceIndex::new(UNib32(*p)))
            .collect();
        let event = Event {
            seq: UVlq32(0),
            result: Ok(EventKind::StreamSideband {
                path: RefVec::Slice { slice: &path },
                sideband,
            }),
        };
        let mut scratch = [0u8; 64];
        event.to_ww_bytes(&mut scratch).unwrap().to_vec()
    }

    /// Wait for the device thread to process what was sent to it
    async fn eventually(data: &Arc<Mutex<SharedTestData>>, f: impl Fn(&SharedTestData) -> bool) {
        for _ in 0..500 {
            if f(&data.lock().unwrap()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("condition not met within 500ms");
    }

    fn sideband(data: &Arc<Mutex<SharedTestData>>) -> Vec<(String, StreamSideband)> {
        data.lock().unwrap().sideband.clone()
    }

    fn sb(name: &str, sideband: StreamSideband) -> (String, StreamSideband) {
        (name.to_string(), sideband)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn basic_type_stream_and_open_close() {
        let (device, data) = start("streams/basic_type");
        let client = connect(&device).await;
        // calling the stream opens it
        let mut stream = client.plain_stream().call().await.unwrap();
        eventually(&data, |d| !d.sideband.is_empty()).await;
        assert_eq!(
            sideband(&data),
            vec![sb("plain_stream", StreamSideband::Open)]
        );

        let mut scratch = [0u8; 64];
        for v in [1u8, 2, 0xAA] {
            device.send(stream_data_ser().plain_stream(&v, &mut scratch).unwrap());
        }
        assert_eq!(stream.recv().await.unwrap(), 1);
        assert_eq!(stream.recv().await.unwrap(), 2);
        assert_eq!(stream.recv().await.unwrap(), 0xAA);

        stream.close().await.unwrap();
        eventually(&data, |d| d.sideband.len() == 2).await;
        assert_eq!(
            sideband(&data)[1],
            sb("plain_stream", StreamSideband::Close)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn char_stream() {
        let (device, data) = start("streams/char");
        let client = connect(&device).await;
        let mut stream = client.char_stream().call().await.unwrap();
        eventually(&data, |d| !d.sideband.is_empty()).await;
        let mut scratch = [0u8; 64];
        for c in ['a', '\u{3b1}', '\u{1f600}', char::MAX] {
            device.send(stream_data_ser().char_stream(&c, &mut scratch).unwrap());
        }
        for c in ['a', '\u{3b1}', '\u{1f600}', char::MAX] {
            assert_eq!(stream.recv().await.unwrap(), c);
        }
        stream.close().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_updates_from_handler() {
        let (device, _data) = start("streams/from_handler");
        let client = connect(&device).await;
        let mut points = client.user_stream().call().await.unwrap();
        let mut array = client.array_of_streams(1).call().await.unwrap();

        // events sent by a handler arrive before its reply
        assert_eq!(client.emit(3).call().await.unwrap(), 3);
        assert_eq!(array.try_recv().unwrap().unwrap().0, vec![0xAB, 0xCD]);
        for i in 0..3 {
            assert_eq!(points.try_recv().unwrap().unwrap(), Point { x: i, y: -i });
        }
        assert_eq!(points.try_recv().unwrap(), None);

        // sync server on an async event loop: events are queued in event scratch, which runs out eventually
        let sent = client.emit(255).call().await.unwrap();
        assert!(sent > 3 && sent < 255, "{sent}");
        assert_eq!(array.try_recv().unwrap().unwrap().0, vec![0xAB, 0xCD]);
        for i in 0..sent as i16 {
            assert_eq!(points.try_recv().unwrap().unwrap(), Point { x: i, y: -i });
        }
        assert_eq!(points.try_recv().unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sideband_reply_from_device() {
        let (device, data) = start("streams/sideband_reply");
        data.lock()
            .unwrap()
            .ack_sideband
            .store(true, Ordering::Relaxed);
        let client = connect(&device).await;
        let mut stream = client.plain_stream().call().await.unwrap();
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Connected
        );
        stream
            .sideband(StreamSideband::User(UNib32(5)))
            .await
            .unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(1), stream.recv_any())
            .await
            .expect("sideband reply reaches the stream")
            .unwrap();
        assert_eq!(
            ev,
            TypedStreamEvent::Sideband(StreamSideband::User(UNib32(5)))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sideband_from_device() {
        let (device, _data) = start("streams/sideband_from_device");
        let client = connect(&device).await;
        let mut stream = client.plain_stream().call().await.unwrap();
        // locally generated when subscribed while connected
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Connected
        );

        device.send(&sideband_event(&[0], StreamSideband::SizeHint(UNib32(3))));
        device.send(&sideband_event(&[0], StreamSideband::FrameSync));
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Sideband(StreamSideband::SizeHint(UNib32(3)))
        );
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Sideband(StreamSideband::FrameSync)
        );
        // recv() refuses sideband instead of data
        device.send(&sideband_event(&[0], StreamSideband::Close));
        assert!(matches!(
            stream.recv().await,
            Err(StreamError::UnexpectedEvent(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn byte_buffer_stream() {
        let (device, _data) = start("streams/byte_buffer");
        let client = connect(&device).await;
        let mut stream = client.vec_stream().call().await.unwrap();

        let mut scratch = [0u8; 512];
        device.send(
            stream_data_ser()
                .vec_stream(&[1, 2, 3], &mut scratch)
                .unwrap(),
        );
        // byte slices are sent as is, without a length
        let TailBytesOwned(bytes) = stream.recv().await.unwrap();
        assert_eq!(bytes, vec![1, 2, 3]);

        let big: Vec<u8> = (0..=255).collect();
        device.send(stream_data_ser().vec_stream(&big, &mut scratch).unwrap());
        device.send(stream_data_ser().vec_stream(&[], &mut scratch).unwrap());
        device.send(stream_data_ser().vec_stream(&[7], &mut scratch).unwrap());
        device.send(&sideband_event(&[2], StreamSideband::Close));
        let mut expected = big.clone();
        expected.push(7);
        assert_eq!(stream.recv_all_bytes().await.unwrap(), expected);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn user_type_stream() {
        let (device, _data) = start("streams/user_type");
        let client = connect(&device).await;
        let mut stream = client.user_stream().call().await.unwrap();
        let mut scratch = [0u8; 64];
        let points = [Point { x: -1, y: 2 }, Point { x: 300, y: -400 }];
        for p in &points {
            device.send(stream_data_ser().user_stream(p, &mut scratch).unwrap());
        }
        assert_eq!(stream.recv().await.unwrap(), Point { x: -1, y: 2 });
        assert_eq!(stream.recv().await.unwrap(), Point { x: 300, y: -400 });
    }

    /// Regression: an item ending mid-byte lost its last bits, and its own sizes mixed with the event's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn odd_sized_stream() {
        let (device, _data) = start("streams/odd_sized");
        let client = connect(&device).await;
        let mut stream = client.odd_stream().call().await.unwrap();
        let (mut scratch, mut alloc_scratch) = ([0u8; 64], [0u8; 64]);
        for (n, name, flag) in [(1, "a", true), (2, "", false), (3, "three", true)] {
            let odd = streams_api::Odd { n, name, flag };
            let event = stream_data_ser().odd_stream(&odd, &mut scratch).unwrap();
            // an alloc server sends the owned item with the same bytes (API-21)
            let owned = streams_api::OddOwned {
                n,
                name: name.into(),
                flag,
            };
            let alloc_event = alloc_server::api_impl::stream_data_ser()
                .odd_stream(&owned, &mut alloc_scratch)
                .unwrap();
            assert_eq!(alloc_event, event);
            device.send(alloc_event);
        }
        for (n, name, flag) in [(1, "a", true), (2, "", false), (3, "three", true)] {
            let odd = stream.recv().await.unwrap();
            assert_eq!((odd.n, odd.name.as_str(), odd.flag), (n, name, flag));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn array_of_streams() {
        let (device, data) = start("streams/array");
        let client = connect(&device).await;
        let mut s1 = client.array_of_streams(1).call().await.unwrap();
        let mut s3 = client.array_of_streams(3).call().await.unwrap();
        eventually(&data, |d| d.sideband.len() == 2).await;
        assert_eq!(
            sideband(&data),
            vec![
                sb("array_of_streams[1]", StreamSideband::Open),
                sb("array_of_streams[3]", StreamSideband::Open)
            ]
        );

        let mut scratch = [0u8; 64];
        device.send(
            stream_data_ser()
                .array_of_streams(3, &[3], &mut scratch)
                .unwrap(),
        );
        device.send(
            stream_data_ser()
                .array_of_streams(1, &[1], &mut scratch)
                .unwrap(),
        );
        // each index only gets its own updates
        assert_eq!(s1.recv().await.unwrap().0, vec![1]);
        assert_eq!(s3.recv().await.unwrap().0, vec![3]);

        device.send(
            stream_data_ser()
                .array_of_streams_sideband(1, StreamSideband::Close, &mut scratch)
                .unwrap(),
        );
        assert!(matches!(
            s1.recv_any().await.unwrap(),
            TypedStreamEvent::Sideband(StreamSideband::Close)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sideband_without_reply_releases_seq() {
        let (device, data) = start("streams/sideband_without_reply_seq");
        let client = connect_one_seq(&device).await;
        let stream = client.plain_stream().call().await.unwrap();
        // with one seq, the sideband waits for the open's to be freed
        seq_released(&client).await;
        // the device acknowledges a sideband its handler returned None for
        stream
            .sideband(StreamSideband::User(UNib32(1)))
            .await
            .unwrap();
        seq_released(&client).await;
        eventually(&data, |d| d.sideband.len() == 2).await;
        assert_eq!(
            sideband(&data),
            vec![
                sb("plain_stream", StreamSideband::Open),
                sb("plain_stream", StreamSideband::User(UNib32(1)))
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sideband_reply_releases_seq() {
        let (device, data) = start("streams/sideband_reply_seq");
        data.lock()
            .unwrap()
            .ack_sideband
            .store(true, Ordering::Relaxed);
        let client = connect_one_seq(&device).await;
        let mut stream = client.plain_stream().call().await.unwrap();
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Connected
        );
        seq_released(&client).await;
        stream
            .sideband(StreamSideband::User(UNib32(2)))
            .await
            .unwrap();
        seq_released(&client).await;
        assert_eq!(
            stream.recv_any().await.unwrap(),
            TypedStreamEvent::Sideband(StreamSideband::User(UNib32(2)))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sink_sideband_from_device() {
        let (device, data) = start("streams/sink_sideband");
        data.lock()
            .unwrap()
            .ack_sideband
            .store(true, Ordering::Relaxed);
        let client = connect(&device).await;
        let mut sink = client.user_sink().await.unwrap();
        let recv = async |sink: &mut wire_weaver_client::Sink<Point>| {
            tokio::time::timeout(Duration::from_secs(1), sink.recv_sideband())
                .await
                .expect("sideband reaches the sink")
                .unwrap()
        };

        // reply to a sideband request
        sink.open().await.unwrap();
        assert_eq!(recv(&mut sink).await, StreamSideband::Open);

        // sent by a handler through its context
        client.sink_sideband(7).call().await.unwrap();
        assert_eq!(recv(&mut sink).await, StreamSideband::User(UNib32(7)));

        // sent from the device event loop
        let mut scratch = [0u8; 64];
        device.send(
            stream_data_ser()
                .user_sink_sideband(StreamSideband::FrameSync, &mut scratch)
                .unwrap(),
        );
        assert_eq!(recv(&mut sink).await, StreamSideband::FrameSync);
        assert_eq!(sink.try_recv_sideband().unwrap(), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sinks() {
        let (device, data) = start("streams/sinks");
        let client = connect(&device).await;

        let mut plain = client.plain_sink().await.unwrap();
        plain.open().await.unwrap();
        plain.send(1).await.unwrap();
        plain.send(2).await.unwrap();
        plain.close().await.unwrap();

        let mut user = client.user_sink().await.unwrap();
        user.send(Point { x: 5, y: -5 }).await.unwrap();

        let mut bytes = client.bytes_sink().await.unwrap();
        bytes.send_bytes(&[1, 2, 3]).await.unwrap();
        bytes.send_bytes(&[]).await.unwrap();

        // requests are processed in order, so all writes are done once this returns
        client.finish().call().await.unwrap();
        let data = data.lock().unwrap();
        assert_eq!(data.plain_sink, vec![1, 2]);
        assert_eq!(data.user_sink, vec![Point { x: 5, y: -5 }]);
        assert_eq!(data.bytes_sink, vec![vec![1, 2, 3], vec![]]);
        assert_eq!(
            data.sideband,
            vec![
                sb("plain_sink", StreamSideband::Open),
                sb("plain_sink", StreamSideband::Close)
            ]
        );
    }

    #[test]
    fn blocking() {
        let (device, data) = start("streams/blocking");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);

        let mut stream = client.plain_stream().blocking_call().unwrap();
        let mut scratch = [0u8; 64];
        device.send(stream_data_ser().plain_stream(&9, &mut scratch).unwrap());
        assert_eq!(stream.recv_blocking().unwrap(), 9);

        let mut sink = client.bytes_sink_blocking().unwrap();
        sink.send_bytes_blocking(&[4, 5]).unwrap();
        sink.close_blocking().unwrap();
        device.send(
            stream_data_ser()
                .bytes_sink_sideband(StreamSideband::SizeHint(UNib32(2)), &mut scratch)
                .unwrap(),
        );
        assert_eq!(
            sink.recv_sideband_blocking().unwrap(),
            StreamSideband::SizeHint(UNib32(2))
        );
        for _ in 0..500 {
            if data.lock().unwrap().sideband.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let data = data.lock().unwrap();
        assert_eq!(data.bytes_sink, vec![vec![4, 5]]);
        assert_eq!(
            data.sideband,
            vec![
                sb("plain_stream", StreamSideband::Open),
                sb("bytes_sink", StreamSideband::Close)
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timeout_async() {
        let (device, _data) = start("streams/timeout_async");
        let client = connect(&device).await;
        let mut stream = client.vec_stream().call().await.unwrap();
        let mut scratch = [0u8; 64];
        device.send(stream_data_ser().vec_stream(&[1], &mut scratch).unwrap());
        // no Close from the device
        let r = stream
            .recv_all_bytes_timeout(Duration::from_millis(50))
            .await;
        assert!(
            matches!(r, Err(StreamError::Other(Error::Timeout))),
            "{r:?}"
        );
    }

    #[test]
    fn timeout_blocking() {
        let (device, _data) = start("streams/timeout_blocking");
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let client = connect_blocking(&device);
        let mut stream = client.vec_stream().blocking_call().unwrap();
        let mut scratch = [0u8; 64];
        device.send(stream_data_ser().vec_stream(&[1], &mut scratch).unwrap());
        let r = stream.recv_all_bytes_timeout_blocking(Duration::from_millis(50));
        assert!(
            matches!(r, Err(StreamError::Other(Error::Timeout))),
            "{r:?}"
        );

        // with a Close in time, the bytes received so far are returned
        let mut stream = client.vec_stream().blocking_call().unwrap();
        device.send(stream_data_ser().vec_stream(&[2], &mut scratch).unwrap());
        device.send(&sideband_event(&[2], StreamSideband::Close));
        let r = stream.recv_all_bytes_timeout_blocking(Duration::from_millis(500));
        assert_eq!(r.unwrap(), vec![2]);
    }

    /// A client of the trait, not of the device: its paths are global ones.
    mod trait_client {
        pub struct TraitClient {
            pub cmd: wire_weaver_client::Commander,
        }

        mod api_client {
            wire_weaver::ww_codegen!(
                streams_api :: Streams for super::TraitClient,
                client = "trait_client",
            );
        }
    }

    /// Connected without the device's API, so the first global path of the connection finds nothing known yet.
    async fn connect_traits_only(device: &TestDevice) -> trait_client::TraitClient {
        let client = wire_weaver_client::DynClient::traits_only(|c| {
            c.in_process_path(device.path())
                .resolver(tests_common::resolver())
        })
        .connect()
        .await
        .expect("connect");
        let gid = streams_api::STREAMS_FULL_GID;
        trait_client::TraitClient {
            cmd: client.global_attachment(gid, "Streams").cmd_tx_take(),
        }
    }

    /// A stream opened by a global trait path as the first request of a connection gets each item: the open waits
    /// for the absolute path, which the device's events name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stream_by_a_global_path_gets_its_items() {
        let (device, data) = start("streams/global_path");
        let client = connect_traits_only(&device).await;
        let mut stream = client.plain_stream().call().await.unwrap();
        eventually(&data, |d| !d.sideband.is_empty()).await;
        let mut scratch = [0u8; 64];
        for v in [1u8, 2] {
            device.send(stream_data_ser().plain_stream(&v, &mut scratch).unwrap());
        }
        assert_eq!(stream.recv().await.unwrap(), 1);
        assert_eq!(stream.recv().await.unwrap(), 2);
        // a plain sink too
        let mut sink = client.plain_sink().await.unwrap();
        sink.send(7).await.unwrap();
        eventually(&data, |d| d.plain_sink == [7]).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stream_by_a_global_path_gets_its_items_blocking() {
        let (device, data) = start("streams/global_path_blocking");
        let client = connect_traits_only(&device).await;
        let open = move || (client.plain_stream().blocking_call().unwrap(), client);
        let (mut stream, _client) = tokio::task::spawn_blocking(open).await.unwrap();
        eventually(&data, |d| !d.sideband.is_empty()).await;
        let mut scratch = [0u8; 64];
        device.send(stream_data_ser().plain_stream(&3, &mut scratch).unwrap());
        assert_eq!(stream.recv().await.unwrap(), 3);
    }

    /// A trait the device doesn't have is an error of the open, as of a call.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stream_of_a_trait_the_device_lacks_does_not_open() {
        use ww_client_server::{ErrorKindOwned, PathKind};

        let (device, data) = start("streams/global_path_missing");
        let client = connect_traits_only(&device).await;
        let path = ww_client_server::resource_path([0]);
        let gid = streams_api::STREAMS_FULL_GID;
        let opened = client
            .cmd
            .prepare_stream::<u8>(PathKind::global(gid, None, "Missing", &path))
            .await;
        assert!(
            matches!(&opened, Err(wire_weaver_client::Error::RemoteError(e))
                if matches!(e.kind, ErrorKindOwned::TraitNotFound)),
            "{:?}",
            opened.err()
        );
        assert!(sideband(&data).is_empty());
    }
}
