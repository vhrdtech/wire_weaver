//! A device whose whole API is a registry, and the dynamic client on it.

use std::time::Duration;

use tests_common::{DeviceApi, TestDevice, TestProcessEventsAsync, Wakeup};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::{CallContext, ConnectionId};
use wire_weaver_client::internal::Command;
use wire_weaver_client::ww_self::{ApiBundleOwned, ValueOwned};
use wire_weaver_client::{ClientConfig, Commander, DynClient, DynResource, Error};
use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned};
use ww_quantity::DynQuantity;
use ww_registry::{Frozen, Instant, Registry, Storage};

/// An empty registry with room for the items of any test.
pub fn registry(name: &'static str) -> Registry {
    Registry::new(storage::<16, 4096>(), name)
}

/// Storage that lives as long as the test.
pub fn storage<const ITEMS: usize, const MODEL: usize>() -> &'static mut Storage<ITEMS, MODEL> {
    Box::leak(Box::new(Storage::new()))
}

struct Served {
    app: Frozen,
    /// The connection of the client that is there; the others are gone.
    connection: Option<ConnectionId>,
}

impl TestProcessEventsAsync for Served {
    type Medium = ();

    async fn process_request_from<'a>(
        &mut self,
        origin: &CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl EventOut,
        _medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.app
            .process_request_async(origin, bytes, scratch, out)
            .await
    }

    async fn poll(&mut self, out: &mut impl EventOut, now_ms: u64) {
        let now = Instant::from_millis(now_ms);
        let here = self.connection;
        let is_here = |connection| Some(connection) == here;
        self.app.poll_async(now, is_here, out).await;
    }

    fn connected(&mut self, connection: ConnectionId) {
        self.connection = Some(connection);
    }

    /// The device sleeps until a method ran, and polls every millisecond only while a client watches something.
    fn wakeup(&mut self) -> Option<Wakeup> {
        let runner = self.app.runner();
        let is_watched = self.app.is_watched();
        Some(Box::pin(async move {
            if is_watched {
                // a reply or the end of the millisecond, whichever is first
                _ = tokio::time::timeout(Duration::from_millis(1), runner.replied()).await;
            } else {
                runner.replied().await;
            }
        }))
    }
}

/// A task that ends with its owner.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A device and its client.
pub struct Bench {
    /// It runs until this is dropped; `None` for one that runs by itself.
    _device: Option<TestDevice>,
    /// The task of the firmware that runs the methods.
    _methods: Option<AbortOnDrop>,
    client: DynClient,
    root: DynResource,
}

impl Bench {
    /// Serve `app` as a whole device and connect to it, knowing nothing of its API.
    pub async fn start(name: &str, app: Frozen) -> Bench {
        _ = tracing_subscriber::fmt().with_test_writer().try_init();
        let bundle =
            ApiBundleOwned::from_ww_bytes_owned(app.introspection()).expect("the model decodes");
        assert_eq!(
            bundle.to_ww_bytes_owned().expect("the model encodes"),
            app.introspection(),
            "the model is written as its type's own serializer does"
        );
        let config = app.link_config();
        let api = DeviceApi {
            hash: config.api_hash,
            ww_self_bytes: app.introspection(),
        };
        let (version, wire) = (config.user_api_version, config.user_api_wire);
        let wire = wire.expect("a registry has a wire version");
        let path = format!("run_time_registry/{name}");
        let runner = app.runner();
        let methods = tokio::spawn(async move {
            loop {
                runner.called().await;
                assert!(runner.run(), "nothing else runs methods");
            }
        });
        let served = Served {
            app,
            connection: None,
        };
        let device = tests_common::start_device_async(&path, served, version, wire, api);
        let path = device.path().to_owned();
        Bench {
            _device: Some(device),
            _methods: Some(AbortOnDrop(methods)),
            ..Bench::connect(&path).await
        }
    }

    /// The device of [start](Self::start) with another client. The link of this one goes first, so what it holds open
    /// is never closed.
    pub async fn reconnect(self) -> Bench {
        let Bench {
            _device: device,
            _methods: methods,
            client,
            root,
        } = self;
        let left = client.disconnect().asynch().await;
        left.expect("the link was up");
        drop(root);
        let path = device.as_ref().expect("it runs here").path().to_owned();
        Bench {
            _device: device,
            _methods: methods,
            ..Bench::connect(&path).await
        }
    }

    /// Connect to the device at `path`, knowing nothing of its API.
    pub async fn connect(path: &str) -> Bench {
        Bench::connect_with(ClientConfig::new().in_process_path(path.to_owned())).await
    }

    /// Connect to the device `config` selects, knowing nothing of its API.
    pub async fn connect_with(config: ClientConfig) -> Bench {
        let client = DynClient::from_config(config.resolver(no_cache()))
            .connect()
            .await
            .expect("connect");
        let bundle = client
            .cmd()
            .device_introspect()
            .expect("the device sent its model");
        let root = DynResource::root(bundle.api_bundle.clone());
        Bench {
            _device: None,
            _methods: None,
            client,
            root,
        }
    }

    pub fn cmd(&self) -> &Commander {
        self.client.cmd()
    }

    pub fn root(&self) -> &DynResource {
        &self.root
    }

    /// The property `name` as a person sees it.
    pub async fn read(&self, name: &str) -> String {
        let property = self.root.child(name).expect("a known property");
        let value = property.read(self.cmd()).await.expect("a read");
        shown(&property, &value)
    }

    /// Write the property `name` from the text of an expression.
    pub async fn write(&self, name: &str, text: &str) -> Result<(), Error> {
        let property = self.root.child(name).expect("a known property");
        let value =
            wire_weaver_client::expr::parse_value(text, value_type(&property), self.root.bundle())
                .expect("a value of the property's type");
        property.write(self.cmd(), &value).await
    }

    /// Call the method `name`, its arguments as expressions.
    pub async fn call(&self, name: &str, arguments: &[&str]) -> Result<Option<ValueOwned>, Error> {
        let method = self.root.child(name).expect("a known method");
        let wire_weaver_client::ww_self::ApiItemKindOwned::Method { args, .. } =
            &method.item().expect("an item").kind
        else {
            panic!("{name} is no method");
        };
        let values: Vec<ValueOwned> = args
            .iter()
            .zip(arguments)
            .map(|(arg, text)| {
                wire_weaver_client::expr::parse_value(text, &arg.ty, self.root.bundle())
                    .expect("a value of the argument's type")
            })
            .collect();
        method.call(self.cmd(), &values).await
    }
}

pub fn value_type(property: &DynResource) -> &wire_weaver_client::ww_self::TypeOwned {
    match &property.item().expect("an item").kind {
        wire_weaver_client::ww_self::ApiItemKindOwned::Property { ty, .. } => ty,
        other => panic!("not a property: {other:?}"),
    }
}

/// `21.5 °C`, or a value without a unit in its own form.
pub fn shown(property: &DynResource, value: &ValueOwned) -> String {
    DynQuantity::from_value(value, value_type(property), property.bundle())
        .map_or_else(|| format!("{value:?}"), |quantity| quantity.to_string())
}

/// A resolver without a cache: what the client knows of the API comes from the device.
pub fn no_cache() -> &'static wire_weaver_client::snapshots::Resolver {
    Box::leak(Box::new(wire_weaver_client::snapshots::Resolver::offline(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
    )))
}

/// Send a request to the item `id` as it is, past the client's own checks, and give the name of the device's error;
/// empty for an answer.
pub async fn refusal(cmd: &Commander, id: u32, kind: RequestKindOwned) -> String {
    let bytes = RequestOwned {
        seq: UVlq32Backfill(0),
        priority: ww_client_server::Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKindOwned::Absolute {
            path: vec![UNib32(id).into()],
        },
        kind,
    }
    .to_ww_bytes_owned()
    .expect("the request encodes");
    let (tx, rx) = tokio::sync::oneshot::channel();
    cmd.send(Command::SendMessage {
        bytes,
        done_tx: Some((tx.into(), Duration::from_secs(2))),
        trace: None,
    })
    .await
    .expect("the link is up");
    match rx.await.expect("the event loop answers") {
        Ok(_) => String::new(),
        Err(Error::RemoteError(error)) => format!("{:?}", error.kind),
        Err(other) => panic!("no answer of the device: {other:?}"),
    }
}

/// A write of these bytes.
pub fn write_of(value: impl SerializeShrinkWrapOwned) -> RequestKindOwned {
    RequestKindOwned::Write {
        data: TailBytesOwned(value.to_ww_bytes_owned().expect("the value encodes")),
    }
}
