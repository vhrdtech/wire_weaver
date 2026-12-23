//! A client and a newer device whose definitions the client's host has no snapshot of (CLT-116).

use super::tests::bundle;
use super::unknown::{Guard, Origin, guard};
use super::*;
use crate::client::introspect::ApiOf;
use crate::config::IntrospectBundle;
use crate::event_loop::core::tests::warnings;
use crate::{Commander, Error};
use tokio::sync::mpsc;
use ww_client_server::PathKind;
use ww_self::signature::{no_resolve, trait_signatures, type_signatures};
use ww_self::{TypeLocationOwned, TypeOwned};
use ww_version::{ApiHashOwned, ApiHashPairOwned, FullVersionOwned, VersionOwned};

const UID: u32 = 0;
const SUB: u32 = 1;
const SET: u32 = 2;
const DROPPED: u32 = 3;
const PING: u32 = 0;
const LATER: u32 = 1;

/// The API at `w1.MINOR`: `sub` items of `Subgroup`, `config` fields of `Config`, `rest` items after `set`.
fn api(wire: &str, sub: &str, config: &str, rest: &str) -> String {
    format!(
        r#"
        #[ww_api_root(wire = "{wire}")]
        #[effect(edit)]
        pub trait Api {{
            fn uid() -> u32;
            ww_impl!(sub: Subgroup);
            fn set(config: Config);
            {rest}
        }}

        #[ww_trait]
        #[effect(edit)]
        trait Subgroup {{
            fn ping() -> u8;
            {sub}
        }}

        #[derive_shrink_wrap]
        pub struct Config {{
            pub level: u8,
            {config}
        }}
        "#
    )
}

fn client() -> ApiBundleOwned {
    let src = api("w1.0", "", "", "fn dropped();");
    bundle("unknown_client", "0.1.0", &src)
}

/// A device one revision ahead of [client], without `dropped`, that leaves `Subgroup` and `Config` out.
fn newer_device() -> ApiBundleOwned {
    let src = api("w1.1", "fn added();", "#[default = 0] pub trim: u8,", "");
    leave_out(bundle("unknown_device", "0.1.1", &src))
}

fn leave_out(device: ApiBundleOwned) -> ApiBundleOwned {
    leave_out_with(device, "Config")
}

/// `device` with `Subgroup` and `type_name` left out, as against a snapshot of its crate.
fn leave_out_with(mut device: ApiBundleOwned, type_name: &str) -> ApiBundleOwned {
    let (trait_idx, trait_crate) = (0u32..)
        .zip(&device.traits)
        .find_map(|(idx, l)| match l {
            ApiLevelLocationOwned::InLine { level, crate_idx } => {
                (level.trait_name == "Subgroup").then_some((idx, *crate_idx))
            }
            _ => None,
        })
        .unwrap();
    let (type_idx, type_crate) = (0u32..)
        .zip(&device.types)
        .find_map(|(idx, l)| match l {
            TypeLocationOwned::InLine {
                ty: TypeOwned::Struct(s),
                crate_idx,
            } => s.is_named(type_name).then_some((idx, *crate_idx)),
            _ => None,
        })
        .unwrap();
    let trait_signature = trait_signatures(&device, trait_idx, &no_resolve).unwrap();
    let type_signature = type_signatures(&device, type_idx, &no_resolve).unwrap();
    device.traits[trait_idx as usize] = ApiLevelLocationOwned::SkippedFullVersion {
        crate_idx: trait_crate,
        trait_name: "Subgroup".into(),
        signature: trait_signature.reference(true),
    };
    device.types[type_idx as usize] = TypeLocationOwned::SkippedFullVersion {
        crate_idx: type_crate,
        type_name: type_name.into(),
        signature: type_signature.reference(true),
    };
    device
}

fn hash(n: u8) -> ApiHashPairOwned {
    ApiHashPairOwned {
        no_docs: ApiHashOwned { hash: vec![n; 8] },
        with_docs: ApiHashOwned { hash: vec![] },
    }
}

/// A resolver with no source, as on a host without a cache, Cargo's sources or a network.
fn nothing_known() -> &'static Resolver {
    Box::leak(Box::new(Resolver::new()))
}

/// A Commander that learned `device` as a connection does.
fn learned(client: &ApiBundleOwned, device: &ApiBundleOwned) -> Commander {
    let resolver = nothing_known();
    let (tx, _rx) = mpsc::channel(1);
    let mut cmd = Commander::new(tx);
    cmd.resolver = resolver;
    let prepared = |bundle: &ApiBundleOwned, n, whose: ApiOf<'_>| {
        IntrospectBundle::from_sent(bundle.clone(), hash(n), 0, resolver, whose).unwrap()
    };
    let client = prepared(client, 1, ApiOf::Client);
    let device = prepared(
        device,
        2,
        ApiOf::Device {
            client: Some(&client),
        },
    );
    cmd.with_facts(|f| {
        f.connected_device.user_api_version = device.api_bundle.crate_version(0).unwrap().clone();
        f.connected_device.user_api_hash = hash(2);
    });
    cmd.set_client_introspect(client);
    cmd.set_device_introspect(device);
    cmd.resolve_api_match().unwrap();
    cmd
}

fn check<const N: usize>(cmd: &Commander, path: [u32; N]) -> Result<(), Error> {
    let path = ww_client_server::resource_path(path);
    cmd.prepare_call::<(), Error>(PathKind::absolute(&path), Ok(vec![]), "")
        .postpone_err
}

fn reason(result: Result<(), Error>) -> String {
    match result {
        Err(Error::IncompatibleResource { reason, .. }) => reason,
        other => panic!("expected an incompatible resource, got {other:?}"),
    }
}

/// What a definition not found leaves open is sent, what a known one doesn't have is refused as missing.
#[test]
fn unknown_is_sent_and_missing_is_refused() {
    let cmd = learned(&client(), &newer_device());
    check(&cmd, [UID]).unwrap();
    check(&cmd, [SUB, PING]).unwrap();
    check(&cmd, [SET]).unwrap();
    assert!(matches!(
        check(&cmd, [DROPPED]),
        Err(Error::NotImplementedByDevice { resource, .. }) if resource == "dropped"
    ));
}

/// One warning names every definition not found with its crate and version; the other one lists what is missing.
#[test]
fn one_warning_names_the_definitions_not_found() {
    let (client, device) = (client(), newer_device());
    let logged = warnings(|| {
        learned(&client, &device);
    });
    let texts: Vec<&str> = logged.iter().map(|(_, text)| text.as_str()).collect();
    let [not_found, missing] = texts[..] else {
        panic!("expected two warnings: {texts:#?}");
    };
    assert!(not_found.contains("test_api 0.1.1"), "{not_found}");
    assert!(not_found.contains("trait Subgroup"), "{not_found}");
    assert!(not_found.contains("type Config"), "{not_found}");
    assert!(missing.contains("dropped"), "{missing}");
    assert!(!missing.contains("sub"), "{missing}");
}

/// Another wire line of the crate that has the definitions: nothing is sent that could be read as something else.
#[test]
fn another_wire_line_is_refused() {
    let mut device = newer_device();
    device.set_crate_wire(0, Some(WireVersion::new(2, 0)));
    let cmd = learned(&client(), &device);
    for result in [
        check(&cmd, [SUB]),
        check(&cmd, [SUB, PING]),
        check(&cmd, [SET]),
    ] {
        let reason = reason(result);
        assert!(reason.contains("different wire lines"), "{reason}");
        assert!(reason.contains("0.1.1"), "{reason}");
    }
    check(&cmd, [UID]).unwrap();
}

/// One crate version with two definitions of a type: the client's is not the device's.
#[test]
fn a_type_changed_without_a_version_bump_is_refused() {
    let src = api("w1.0", "", "pub trim: u16,", "");
    let device = leave_out(bundle("unknown_unbumped", "0.1.0", &src));
    let cmd = learned(&client(), &device);
    let reason = reason(check(&cmd, [SET]));
    assert!(reason.contains("test_api::Config"), "{reason}");
    assert!(reason.contains("without a version bump"), "{reason}");
    // the trait beside it is the same definition
    check(&cmd, [SUB, PING]).unwrap();
}

/// An older device that left its trait out: `#[since]` still tells what it can't have.
#[test]
fn since_is_checked_under_an_unknown_trait() {
    let src = api("w1.2", "#[since = \"w1.2\"] fn later();", "", "");
    let client = bundle("unknown_since_client", "0.1.2", &src);
    let cmd = learned(&client, &newer_device());
    check(&cmd, [SUB, PING]).unwrap();
    assert!(matches!(
        check(&cmd, [SUB, LATER]),
        Err(Error::OlderProtocol { device_wire, .. }) if device_wire == WireVersion::new(1, 1)
    ));
}

/// On the design line any revision can change the bytes: only the same crate version with an equal signature is
/// taken. A signature names the crate version, so it says nothing across versions.
#[test]
fn the_design_line_needs_the_same_version() {
    let on_design_line = |mut bundle: ApiBundleOwned| {
        bundle.set_crate_wire(0, Some(WireVersion::new(0, 0)));
        bundle
    };
    let client = on_design_line(client());
    let src = api("w1.0", "", "", "fn dropped();");
    let newer = leave_out(on_design_line(bundle("unknown_design", "0.1.1", &src)));
    let same = leave_out(client.clone());
    let verdict = |device: &ApiBundleOwned, id: u32| {
        let path = ww_client_server::resource_path([id]);
        let compat = ApiCompat::new(&client, device, nothing_known());
        compat.resolve(&path).unwrap().verdict.clone()
    };
    for id in [SUB, SET] {
        assert_eq!(verdict(&same, id), Verdict::Compatible);
        let Verdict::Incompatible(reason) = verdict(&newer, id) else {
            panic!("another revision of the design line passed");
        };
        assert!(reason.contains("design line"), "{reason}");
    }
}

/// A generic type left out, and a trait that uses it: an instance is compared by the generic definition.
#[test]
fn generic_definitions_are_compared_as_declared() {
    let source = |field: &str, rest: &str| {
        let src = api("w1.0", "fn first() -> Pair<u8>;", "", rest);
        format!(
            "{src}\n#[derive_shrink_wrap]\npub struct Pair<T> {{ pub a: T, pub b: T, {field} }}"
        )
    };
    const READ: u32 = 3;
    let client = bundle(
        "unknown_generic_client",
        "0.1.0",
        &source("", "fn read() -> Pair<u8>;"),
    );
    // the same crate version: only equal signatures pass
    let same = leave_out_with(client.clone(), "Pair");
    let cmd = learned(&client, &same);
    check(&cmd, [SUB, LATER]).unwrap();
    check(&cmd, [READ]).unwrap();

    let device = |name, rest| {
        let field = "#[default = 0] pub c: u8,";
        leave_out_with(bundle(name, "0.1.1", &source(field, rest)), "Pair")
    };
    let newer = device("unknown_generic_newer", "fn read() -> Pair<u8>;");
    check(&learned(&client, &newer), [READ]).unwrap();
    // the device names the type argument itself, a changed one is seen
    let other = device("unknown_generic_other", "fn read() -> Pair<u32>;");
    reason(check(&learned(&client, &other), [READ]));
}

/// The comparison looks definitions up through the connection's resolver only, never the process-wide one, which can
/// fetch: that one knows the device's `Config` here, and the reason would name the field.
#[test]
fn the_process_wide_resolver_is_not_asked() {
    let full = |name, config| bundle(name, "0.9.9", &api("w1.0", "", config, ""));
    let client = full("unknown_asked_client", "");
    let device = full("unknown_asked_device", "pub trim: u16,");
    let version = device.crate_version(0).unwrap().clone();
    let bytes: &'static [u8] = ww_self::snapshot::encode(&device).unwrap().leak();
    let name: &'static str = ww_snapshots::file::file_name(&version).leak();
    let snapshots: &'static [_] = vec![(name, bytes)].leak();
    let set = ww_snapshots::Set::new(snapshots, &[], &[]);
    ww_snapshots::embed(Box::leak(Box::new(set)));
    assert!(
        Resolver::global().snapshot(&version).is_some(),
        "the process-wide resolver has it"
    );
    let cmd = learned(&client, &leave_out(device));
    let reason = reason(check(&cmd, [SET]));
    assert!(reason.contains("is not known here"), "{reason}");
}

#[test]
fn guard_rules() {
    let version =
        |minor, patch| FullVersionOwned::new("dep".into(), VersionOwned::new(0, minor, patch));
    let run =
        |client: (u32, u32, Option<(u32, u32)>), device: (u32, u32, Option<(u32, u32)>), same| {
            let (client_version, device_version) =
                (version(client.0, client.1), version(device.0, device.1));
            let wire = |w: Option<(u32, u32)>| w.map(|(line, rev)| WireVersion::new(line, rev));
            guard(
                "type T",
                Origin {
                    version: &client_version,
                    wire: wire(client.2),
                },
                Origin {
                    version: &device_version,
                    wire: wire(device.2),
                },
                same,
            )
        };
    let refused = |guard, why: &str| match guard {
        Guard::Refused(reason) => assert!(reason.contains(why), "{reason}"),
        other => panic!("expected a refusal with {why:?}, got {other:?}"),
    };
    let other = Some(false);
    // equal signatures are one definition, whatever the versions
    assert_eq!(run((1, 0, None), (2, 0, None), Some(true)), Guard::Same);
    assert_eq!(
        run((1, 0, Some((0, 0))), (1, 1, Some((0, 0))), Some(true)),
        Guard::Same
    );
    // one line, whatever the crate versions
    let (w1, w1_4, w2, w0) = (Some((1, 0)), Some((1, 4)), Some((2, 0)), Some((0, 0)));
    assert_eq!(run((1, 0, w1), (2, 0, w1_4), other), Guard::Line);
    refused(run((1, 0, w1), (1, 1, w2), other), "different wire lines");
    refused(run((1, 0, w1), (1, 0, w1), other), "version bump");
    refused(run((1, 0, w0), (1, 1, w0), other), "design line");
    refused(run((1, 0, w0), (1, 1, w0), None), "design line");
    // no wire version on a side: the crate versions decide
    assert_eq!(run((1, 0, None), (1, 1, w1), other), Guard::Line);
    refused(
        run((1, 0, None), (2, 0, w1), other),
        "incompatible crate versions",
    );
}

/// The whole way over the simulated UDP device (`in_process`): connect, introspection, calls.
#[cfg(feature = "in_process")]
mod over_udp {
    use super::*;
    use crate::PreparedConnection;
    use crate::event_loop::device_e2e_tests::TokioClock;
    use crate::{ClientConfig, WwClient};
    use std::sync::Mutex;
    use wire_weaver::shrink_wrap::{
        DeserializeShrinkWrap, Error as ShrinkWrapError, SerializeShrinkWrapOwned,
    };
    use wire_weaver::{EventOut, EventQueue};
    use ww_client_server::{ErrorKind, Request, RequestKind, StreamSideband, util};
    use ww_device::ww_link::UDP_MAX_DATAGRAM_LEN as DATAGRAM;
    use ww_version::{ApiHash, ApiHashPair, FullVersion, Version};

    const DEVICE_API: FullVersion<'static> = FullVersion::new("test_api", Version::new(0, 1, 1));
    const MAX_MESSAGE: usize = 1024;

    struct Client(Commander);

    impl WwClient for Client {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
            Ok(Client(cmd))
        }
    }

    /// Answers `uid`, `sub.ping` and `set`, keeps the paths called.
    struct Device<'a> {
        introspection: Vec<u8>,
        called: &'a Mutex<Vec<Vec<u32>>>,
    }

    impl wire_weaver::WireWeaverAsyncApiBackend for Device<'_> {
        type Medium = ();
        type Lock = wire_weaver::CriticalSectionRawMutex;

        async fn process_bytes<'a>(
            &mut self,
            _origin: &wire_weaver::CallContext,
            out: &mut EventQueue<'_, Self::Lock>,
            _medium: (),
            data: &[u8],
            scratch: &'a mut [u8],
        ) -> Result<&'a [u8], ShrinkWrapError> {
            let request = Request::from_ww_bytes(data)?;
            let seq = request.seq.0;
            if matches!(request.kind, RequestKind::Introspect) {
                for chunk in self.introspection.chunks(128) {
                    out.send_with(|scratch| {
                        util::ser_stream_data_bytes_event(scratch, seq, &[], chunk).map(|b| b.len())
                    })
                    .await
                    .unwrap();
                }
                out.send_with(|scratch| {
                    util::ser_stream_sideband_event(scratch, seq, &[], StreamSideband::Close)
                        .map(|b| b.len())
                })
                .await
                .unwrap();
                return Ok(&[]);
            }
            let PathKind::Absolute { path } = request.path_kind else {
                return util::ser_err_event(scratch, seq, refused());
            };
            let path: Vec<u32> = path.iter().map(|id| id.unwrap().get().0).collect();
            self.called.lock().unwrap().push(path.clone());
            match path[..] {
                [UID] => util::ser_value_event(scratch, seq, &7u32.to_le_bytes()),
                [SUB, PING] => util::ser_value_event(scratch, seq, &[42]),
                [SET] => util::ser_value_event(scratch, seq, &[]),
                _ => util::ser_err_event(scratch, seq, refused()),
            }
        }

        fn version(&self) -> FullVersion<'_> {
            DEVICE_API
        }
    }

    fn refused() -> ww_client_server::Error<'static> {
        ww_client_server::Error::new(0, ErrorKind::BadPath)
    }

    async fn serve(port: crate::in_process::UdpPort, mut device: Device<'_>) {
        use ww_device::udp::{SocketSink, SocketSource};
        let config = ww_device::LinkConfig::new(
            DEVICE_API,
            WireVersion::new(1, 1),
            ApiHashPair {
                no_docs: ApiHash::new(&[2; 8]),
                with_docs: ApiHash::new(&[]),
            },
            Default::default(),
            ww_client_server::COMPACT_VERSION,
        );
        let mut tx_frame = vec![0u8; DATAGRAM];
        let mut rx_buf = Box::new(ww_device::RxBuffer::<DATAGRAM, MAX_MESSAGE>::new());
        let (mut scratch, mut event_scratch) = (vec![0u8; MAX_MESSAGE], vec![0u8; 512]);
        let mut server = ww_device::Server::new(
            config,
            ww_device::FramedTx::new(SocketSink::new(&port), &mut tx_frame),
            ww_device::FramedRx::new(SocketSource::new(&port), rx_buf.assembly_buf(DATAGRAM)),
            TokioClock(tokio::time::Instant::now()),
            &mut scratch,
            &mut event_scratch,
        );
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut device).await;
        }
    }

    async fn call<T: wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned, const N: usize>(
        client: &Client,
        path: [u32; N],
        args: &[u8],
    ) -> Result<T, Error> {
        let path = ww_client_server::resource_path(path);
        client
            .0
            .prepare_call::<T, Error>(PathKind::absolute(&path), Ok(args.to_vec()), "")
            .call()
            .await
    }

    /// A released client and a newer device on one wire line, no snapshot of the device's crate on this host.
    #[tokio::test]
    async fn an_older_client_calls_a_newer_device() {
        const PATH: &str = "unknown_tests/newer_device";
        let port = crate::in_process::udp_device(PATH);
        let called = Mutex::new(vec![]);
        let device = Device {
            introspection: newer_device().to_ww_bytes_owned().unwrap(),
            called: &called,
        };
        let client = client();
        let config = ClientConfig::default()
            .in_process_path(PATH.into())
            .client_version(
                client.crate_version(0).unwrap().clone(),
                WireVersion::new(1, 0),
            )
            .introspect_client(&client.to_ww_bytes_owned().unwrap(), hash(1))
            .resolver(nothing_known());
        let host = async {
            let client = PreparedConnection::<Client>::new(config)
                .connect()
                .await
                .unwrap();
            assert_eq!(call::<u32, _>(&client, [UID], &[]).await.unwrap(), 7);
            assert_eq!(call::<u8, _>(&client, [SUB, PING], &[]).await.unwrap(), 42);
            call::<(), _>(&client, [SET], &[1, 5]).await.unwrap();
            let dropped = call::<(), _>(&client, [DROPPED], &[]).await;
            assert!(
                matches!(dropped, Err(Error::NotImplementedByDevice { .. })),
                "{dropped:?}"
            );
        };
        tokio::select! {
            () = serve(port, device) => unreachable!("the device serves forever"),
            () = host => {}
        }
        assert_eq!(
            *called.lock().unwrap(),
            [vec![UID], vec![SUB, PING], vec![SET]]
        );
    }
}
