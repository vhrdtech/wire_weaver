//! Owned no-alloc lists (`shrink_wrap::ArrayVec<T, N>`, EVO-103) of a struct and of a primitive, as `array_vec_api`
//! declares them: `ww api check` passes, the snapshot and the API model hold a `MaxLen<Vec<T>, N>`, values round-trip
//! between the generated server and client, and more than `N` items are refused when read, with a typed error.

use array_vec_api::{Key, KeyCode, Layer, MAX_KEYS, MAX_REPORT};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tests_common::TestDevice;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{ArrayString, ArrayVec};
use wire_weaver_cli::cmd::api::check::{self, CheckOptions};
use wire_weaver_client::ww_numeric::NumericValue;
use wire_weaver_client::ww_self::{ApiBundleOwned, ApiItemKindOwned, TypeOwned, ValueOwned};
use wire_weaver_client::{ClientConfig, DynClient, DynResource};

#[derive(Default)]
struct SharedTestData {
    layer: Layer,
    report: Vec<u8>,
}

mod server {
    use super::*;
    use tests_common::TestProcessEvents;
    use wire_weaver::{GetResult, SetResult};

    pub struct Server {
        pub data: Arc<Mutex<SharedTestData>>,
        /// Backs the borrowed lists the handlers return.
        pub keys: [Key; MAX_KEYS],
        pub report: [u8; MAX_REPORT],
    }

    impl Server {
        fn set_layer(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
            layer: Layer,
        ) -> RpcResult<()> {
            self.data.lock().unwrap().layer = layer;
            Ready(())
        }

        fn layer(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<Layer> {
            Ready(self.data.lock().unwrap().layer.clone())
        }

        fn reverse(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
            keys: MaxLen<RefVec<'_, Key>, MAX_KEYS>,
        ) -> RpcResult<MaxLen<RefVec<'_, Key>, MAX_KEYS>> {
            let len = keys.len();
            for (i, key) in keys.iter().enumerate() {
                self.keys[len - 1 - i] = key.unwrap();
            }
            Ready(
                MaxLen::new(RefVec::Slice {
                    slice: &self.keys[..len],
                })
                .unwrap(),
            )
        }

        fn set_report(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
            value: MaxLen<RefVec<'_, u8>, MAX_REPORT>,
        ) -> SetResult<CommonError<'_>> {
            self.data.lock().unwrap().report = value.as_slice().to_vec();
            SetResult::Set
        }

        fn get_report(
            &mut self,
            _cx: &mut Context<'_, impl BlockingEventOut>,
        ) -> GetResult<MaxLen<RefVec<'_, u8>, MAX_REPORT>, CommonError<'_>> {
            let report = self.data.lock().unwrap().report.clone();
            self.report[..report.len()].copy_from_slice(&report);
            GetResult::Value(MaxLen::new(RefVec::new_bytes(&self.report[..report.len()])).unwrap())
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            array_vec_api :: ArrayVecs for super::Server,
            server = true, no_alloc = true, use_async = false,
            method_model = "_=immediate",
            property_model = "_=get_set",
        );
    }

    impl TestProcessEvents for Server {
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
            array_vec_api :: ArrayVecs for super::StdClient,
            client = "std_client",
        );
    }
}

use server::api_impl;
use std_client::StdClient;

fn api_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../array_vec_api")
}

fn new_server() -> (server::Server, Arc<Mutex<SharedTestData>>) {
    let data = Arc::new(Mutex::new(SharedTestData::default()));
    let key = Key {
        code: KeyCode(0),
        hold: false,
    };
    let server = server::Server {
        data: data.clone(),
        keys: [key; MAX_KEYS],
        report: [0; MAX_REPORT],
    };
    (server, data)
}

fn start(path: &str) -> (TestDevice, Arc<Mutex<SharedTestData>>) {
    let _ = tracing_subscriber::fmt::try_init();
    let (server, data) = new_server();
    let device = tests_common::start_device(
        path,
        server,
        array_vec_api::ARRAY_VECS_FULL_GID,
        array_vec_api::ARRAY_VECS_WIRE_VERSION,
        tests_common::api!(api_impl),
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

fn bundle() -> Arc<ApiBundleOwned> {
    Arc::new(wire_weaver_core::load(&api_path(), Some("ArrayVecs".into()), false).unwrap())
}

fn key(code: u8, hold: bool) -> Key {
    Key {
        code: KeyCode(code),
        hold,
    }
}

fn keys<const N: usize>(items: &[Key]) -> ArrayVec<Key, N> {
    let mut keys = ArrayVec::default();
    for item in items {
        keys.push(*item).unwrap();
    }
    keys
}

fn layer() -> Layer {
    let mut report = ArrayVec::default();
    for byte in [0x02, 0x04, 0x05] {
        report.push(byte).unwrap();
    }
    Layer {
        name: ArrayString::try_from("base").unwrap(),
        keys: keys(&[key(4, false), key(5, true)]),
        report,
    }
}

#[test]
fn api_check_passes() {
    console::set_colors_enabled(false);
    std::env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let checked = check::render(
        "tests/array_vec_api".into(),
        CheckOptions {
            require_current: true,
            ..CheckOptions::default()
        },
    )
    .expect("checks");
    assert_eq!(checked.verdict, Ok(()), "{}", checked.text);
}

/// The snapshot and the API model read from source hold each list as a `MaxLen<Vec<T>, N>`, `N` read from its const.
#[test]
fn bounded_list_in_the_snapshot() {
    let snapshot =
        std::fs::read_to_string(api_path().join("api_snapshots/array_vec_api_0_1_0.ron")).unwrap();
    assert!(
        snapshot.contains("ty: MaxLen(max_len: Fixed(4), ty: Vec(OutOfLine(type_idx: 1)))"),
        "{snapshot}"
    );
    assert!(
        snapshot.contains("ty: MaxLen(max_len: Fixed(6), ty: Vec(NumericAny(Base(U8))))"),
        "{snapshot}"
    );

    let bundle = bundle();
    let reverse = bundle.get_item(&[2]).unwrap();
    let ApiItemKindOwned::Method {
        args, return_ty, ..
    } = &reverse.kind
    else {
        panic!("method");
    };
    for ty in [&args[0].ty, return_ty.as_ref().unwrap()] {
        assert_eq!(ty.max_len(&bundle).unwrap(), Some(MAX_KEYS as u32));
        assert!(matches!(ty, TypeOwned::MaxLen { ty, .. } if matches!(**ty, TypeOwned::Vec(_))));
    }
    let report = bundle.get_item(&[3]).unwrap();
    let ApiItemKindOwned::Property { ty, .. } = &report.kind else {
        panic!("property");
    };
    assert_eq!(ty.human_name(false, &bundle).unwrap(), "MaxLen<Vec<u8>, 6>");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round_trip() {
    let (device, data) = start("array_vec/round_trip");
    let client = connect(&device).await;

    client.set_layer(layer()).call().await.unwrap();
    assert_eq!(data.lock().unwrap().layer, layer());
    assert_eq!(client.layer().call().await.unwrap(), layer());

    let at_bound = [key(1, false), key(2, true), key(3, false), key(4, true)];
    let reversed = client
        .reverse(MaxLen::new(at_bound.to_vec()).unwrap())
        .call()
        .await
        .unwrap();
    let mut expected = at_bound.to_vec();
    expected.reverse();
    assert_eq!(reversed.into_inner(), expected);

    let report = MaxLen::new(vec![0, 0, 4, 5, 6, 7]).unwrap();
    client.write_report(report.clone()).write().await.unwrap();
    assert_eq!(client.read_report().read().await.unwrap(), report);

    // the client doesn't send more than N items
    let too_many = MaxLen::new_unchecked(vec![key(9, false); MAX_KEYS + 1]);
    assert!(client.reverse(too_many).call().await.is_err());
    let too_long = MaxLen::new_unchecked(vec![1; MAX_REPORT + 1]);
    assert!(client.write_report(too_long).write().await.is_err());
    assert_eq!(data.lock().unwrap().report, vec![0, 0, 4, 5, 6, 7]);
}

/// The bytes of a list of `N + 1` items, as an older or misbehaving writer might send: `MaxLenExceeded` from the
/// type, `ArgsDesFailed` from the server, which doesn't run the handler.
#[test]
fn more_than_n_items_are_refused() {
    use ww_client_server::{ErrorKind, Event, PathKind, Request, RequestKind};

    // `Layer` written with unbounded lists: its bytes, with as many keys as given
    #[derive_shrink_wrap(borrowed)]
    struct UnboundedLayer<'i> {
        name: &'i str,
        keys: RefVec<'i, Key>,
        report: RefVec<'i, u8>,
    }
    #[derive_shrink_wrap(borrowed)]
    struct SetLayerArgs<'i> {
        layer: UnboundedLayer<'i>,
    }
    let all_keys = [key(1, false); MAX_KEYS + 1];
    let (mut server, data) = new_server();
    for (len, accepted) in [(MAX_KEYS, true), (MAX_KEYS + 1, false)] {
        let layer = UnboundedLayer {
            name: "base",
            keys: RefVec::Slice {
                slice: &all_keys[..len],
            },
            report: RefVec::new_bytes(&[]),
        };
        let mut layer_buf = [0u8; 64];
        let layer_bytes = layer.to_ww_bytes(&mut layer_buf).unwrap();
        let decoded = Layer::from_ww_bytes(layer_bytes);
        if accepted {
            assert_eq!(decoded.unwrap().keys.len(), MAX_KEYS);
        } else {
            assert_eq!(decoded.err(), Some(ShrinkWrapError::MaxLenExceeded));
        }

        let mut args_buf = [0u8; 64];
        let args = SetLayerArgs { layer }.to_ww_bytes(&mut args_buf).unwrap();
        let request = Request {
            seq: shrink_wrap::UVlq32Backfill(1),
            priority: ww_client_server::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::Absolute {
                path: RefVec::Slice {
                    slice: &ww_client_server::resource_path([0]),
                },
            },
            kind: RequestKind::Call {
                args: shrink_wrap::tail_bytes::TailBytes(args),
            },
        };
        let mut request_buf = [0u8; 128];
        let request = request.to_ww_bytes(&mut request_buf).unwrap();
        let mut scratch = [0u8; 256];
        let mut queue_buf = [0u8; 256];
        let buffer = wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut queue_buf);
        let mut out = buffer.queue();
        let event = server
            .process_request_bytes(request, &mut scratch, &mut out, ())
            .unwrap();
        let event = Event::from_ww_bytes(event).unwrap();
        match event.result {
            Ok(_) => assert!(accepted),
            Err(e) => {
                assert!(!accepted);
                assert!(matches!(e.kind, ErrorKind::ArgsDesFailed), "{e:?}");
            }
        }
    }
    assert_eq!(data.lock().unwrap().layer.keys.len(), MAX_KEYS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dynamic_client_honours_the_bound() {
    let (device, data) = start("array_vec/dynamic");
    let client = DynClient::from_config(
        ClientConfig::new()
            .in_process_path(device.path())
            .resolver(tests_common::resolver()),
    )
    .connect()
    .await
    .expect("connect");
    let cmd = client.cmd();
    let root = DynResource::root(bundle());
    let bytes = |len: usize| {
        ValueOwned::Vec(
            (0..len)
                .map(|_| ValueOwned::Numeric(NumericValue::U8(7)))
                .collect(),
        )
    };
    let report = root.child("report").unwrap();
    report.write(cmd, &bytes(MAX_REPORT)).await.unwrap();
    assert_eq!(data.lock().unwrap().report, vec![7; MAX_REPORT]);
    let err = report
        .write(cmd, &bytes(MAX_REPORT + 1))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("at most 6"), "{err}");
    assert_eq!(data.lock().unwrap().report, vec![7; MAX_REPORT]);
}
