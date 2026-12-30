//! TEST-31: golden request bytes of the generated clients (CLT-14). Each client of a test API is built on a
//! [Commander] whose event loop is this test, and every kind of request it can prepare is compared with
//! `client_requests.txt`. `DISPATCH_GOLDEN=update cargo nextest run -p dispatch_golden client_requests` adds the bytes
//! of new requests; it refuses to change recorded ones.

#[path = "client/lengths.rs"]
mod lengths;

use std::collections::BTreeMap;
use std::fmt::Write;
use std::future::Future;
use std::path::Path;

use tokio::sync::mpsc;
use wire_weaver_client::internal::Command;
use wire_weaver_client::observe::ObserveMode;
use wire_weaver_client::ww_client_server::stream::StreamCursor;
use wire_weaver_client::{ClientConfig, Commander, WwClient};

/// A client of an API root over nothing but its [Commander].
macro_rules! root_client {
    ($module:ident, $api:ident :: $root:ident) => {
        mod $module {
            use super::*;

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

            pub mod generated {
                wire_weaver::ww_codegen!(
                    $api :: $root for super::Client,
                    client = "std_client",
                );
            }
        }
    };
}

root_client!(args_evolution, args_evolution_api::ArgsEvolution);
root_client!(bounded, bounded_api::Bounded);
root_client!(consts, consts_api::ConstsTest);
root_client!(credit_sink, credit_sink_api::CreditSinks);
root_client!(generics, generics_api::Generics);
root_client!(keyed, keyed_api::Dissector);
root_client!(methods, methods_api::Methods);
root_client!(observe, observe_api::Observe);
root_client!(properties, properties_api::Properties);
root_client!(recursive, recursive_api::Recursive);
root_client!(series, series_api::Sequences);
root_client!(staged, staged_api::Staged);
root_client!(streams, streams_api::Streams);
root_client!(streams_reliable, streams_reliable_api::StreamsReliable);
root_client!(traits, traits_api::Traits);

/// A client of one trait by its global path.
mod boot {
    use super::*;

    pub struct Client {
        pub cmd: Commander,
    }

    mod generated {
        wire_weaver::ww_codegen!(
            global_boot_api :: Boot for super::Client,
            client = "trait_client",
        );
    }
}

/// A client of one sub-level by a path known only at run time.
mod channel {
    wire_weaver::ww_codegen!(
        shared_sub_level_api :: common :: Channel for ChannelClient,
        client = "sub_level",
    );
}

/// The event loop's end of a [Commander], and the requests recorded so far.
struct Recorder {
    commands: mpsc::Receiver<Command>,
    commander: Commander,
    requests: BTreeMap<String, String>,
}

impl Recorder {
    fn new() -> Self {
        let (tx, commands) = mpsc::channel(64);
        Self {
            commands,
            commander: Commander::new(tx),
            requests: BTreeMap::new(),
        }
    }

    /// The first request `call` sends. The call is dropped then, nobody answers it.
    async fn record(&mut self, name: &str, call: impl Future) {
        let bytes = self.first_request(name, call).await;
        // what the dropped call still sends (an observer that goes away stops observing) isn't the next call's
        tokio::task::yield_now().await;
        while self.commands.try_recv().is_ok() {}
        let before = self.requests.insert(name.to_string(), hex::encode(bytes));
        assert!(before.is_none(), "{name} recorded twice");
    }

    async fn first_request(&mut self, name: &str, call: impl Future) -> Vec<u8> {
        let mut call = std::pin::pin!(call);
        loop {
            let command = tokio::select! {
                biased;
                command = self.commands.recv() => command,
                _ = &mut call => self.commands.try_recv().ok(),
            };
            match command.unwrap_or_else(|| panic!("{name}: ended without a request")) {
                Command::SendMessage { bytes, .. }
                | Command::SendDetached { bytes, .. }
                | Command::OpenStream { bytes, .. } => return bytes,
                Command::OnStreamEvent { registered_tx, .. } => {
                    registered_tx.send(()).expect("the caller waits for it");
                }
                _ => {}
            }
        }
    }
}

/// `record!(recorder, "api", client.name(args).call())`: named after the call itself, so a name can't go stale.
macro_rules! record {
    ($recorder:ident, $api:literal, $($call:tt)+) => {{
        let name = stringify!($($call)+).split_whitespace().collect::<String>();
        $recorder.record(&format!("{}: {name}", $api), async { _ = $($call)+.await; }).await;
    }};
}

async fn methods(r: &mut Recorder) {
    let client = methods::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "methods", client.no_args().call());
    record!(r, "methods", client.one_plain_arg(0xAA).call());
    record!(r, "methods", client.one_plain_arg(0xAA).call_forget());
    record!(r, "methods", client.plain_return().call());
    let u = methods_api::UserDefinedOwned {
        a: 1,
        b: vec![2, 3, 4],
    };
    record!(r, "methods", client.user_arg(u).call());
    record!(r, "methods", client.fallible(3).call());
    record!(r, "methods", client.listed_errors(1).call());
    record!(r, "methods", client.unit(0).double(5).call());
    record!(r, "methods", client.unit(300).halve(5).call());
    record!(r, "methods", client.unit_valid_indices().read());
    record!(r, "methods", client.plug().vbus_cycle().call());
}

async fn args(r: &mut Recorder) {
    let client = args_evolution::Client {
        cmd: r.commander.clone(),
    };
    let cfg = args_evolution_api::Config { a: 1, b: 0x203 };
    record!(r, "args_evolution", client.configure(1, 0x203).call());
    record!(r, "args_evolution", client.configure_flat(cfg).call());
    record!(
        r,
        "args_evolution",
        client.with_defaults(1, 2, Some(3), "four".into()).call()
    );
    record!(r, "args_evolution", client.sums(cfg).call());

    let client = bounded::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "bounded", client.name(4).call());
    record!(r, "bounded", client.unbounded(vec![1, 2, 3]).call());
    record!(r, "bounded", client.read_label().read());

    let client = generics::Client {
        cmd: r.commander.clone(),
    };
    let pair = generics_api::Pair { a: 1, b: 0x203 };
    record!(r, "generics", client.swap(pair).call());
    let window = generics_api::Window {
        samples: [1, 2, 3, 4],
    };
    record!(r, "generics", client.sum(window).call());
    record!(
        r,
        "generics",
        client.write_voltage(generics_api::Volt::new(-5)).write()
    );

    let client = recursive::Client {
        cmd: r.commander.clone(),
    };
    let tree = recursive_api::TreeOwned {
        label: "root".into(),
        children: vec![recursive_api::TreeOwned {
            label: "leaf".into(),
            children: vec![],
        }],
    };
    record!(r, "recursive", client.write_tree(tree).write());
    record!(r, "recursive", client.read_tree().read());

    let client = series::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "series", client.sum(vec![1, 2, 300].into()).call());
    record!(r, "series", client.ramp(-3, 9).call());
}

async fn properties(r: &mut Recorder) {
    let client = properties::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "properties", client.read_x().read());
    record!(r, "properties", client.write_x(7).write());
    record!(r, "properties", client.write_x(7).write_forget());
    record!(r, "properties", client.write_mode(7).write());
    let custom = properties_api::CustomOwned {
        z: 1,
        inner: vec![properties_api::InnerOwned {
            u: 2,
            v: "three".into(),
        }],
    };
    record!(r, "properties", client.write_custom(custom).write());
    record!(r, "properties", client.ch(2).read_level().read());
    record!(r, "properties", client.ch(2).write_level(9).write());
    record!(r, "properties", client.ch_valid_indices().read());

    let client = consts::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "consts", client.info().read_NAME().read());
    record!(r, "consts", client.channel(1).read_GAIN().read());

    let client = staged::Client {
        cmd: r.commander.clone(),
    };
    let duty = staged_api::Duty::bounded(40);
    record!(r, "staged", client.leg(1).write_duty(duty).write());
    record!(r, "staged", client.commit_staged().commit());
    record!(r, "staged", client.commit_staged().commit_forget());
    record!(r, "staged", client.leg(1).commit_staged().commit());

    let client = observe::Client {
        cmd: r.commander.clone(),
    };
    let mode = ObserveMode::Periodic {
        every: ww_si::Micros::new(wire_weaver::shrink_wrap::UNib32(10_000)),
    };
    record!(r, "observe", client.observe_mode(mode).subscribe());
    record!(r, "observe", client.bank(2).observe_level(mode).subscribe());
}

async fn streams(r: &mut Recorder) {
    let cursor = StreamCursor {
        session: wire_weaver::shrink_wrap::UVlq32(5),
        pos: wire_weaver::shrink_wrap::UVlq64(1000),
    };
    let client = streams::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "streams", client.plain_stream().call());
    record!(r, "streams", client.array_of_streams(3).call());
    record!(r, "streams", client.array_of_streams_valid_indices().read());

    let client = streams_reliable::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "streams_reliable", client.rx().call());
    let cfg = streams_reliable_api::SampleConfig { rate: 100 };
    record!(r, "streams_reliable", client.samples(cfg).call());
    record!(r, "streams_reliable", client.chunks(8).call());
    record!(r, "streams_reliable", client.samples_resume(cursor).call());
    record!(r, "streams_reliable", client.samples_status().read());

    let client = credit_sink::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "credit_sink", client.plan_status().read());
    record!(r, "credit_sink", client.plan_resume(cursor));

    let client = keyed::Client {
        cmd: r.commander.clone(),
    };
    let endpoint = |port| keyed_api::Endpoint {
        addr: [10, 0, 0, 1],
        port: keyed_api::Port(port),
    };
    let key = keyed_api::FlowKey {
        proto: keyed_api::Proto::Udp,
        src: endpoint(53),
        dst: endpoint(5353),
        first_seen: ww_si::origins::DeviceMicros::from_raw(77),
    };
    record!(r, "keyed", client.flow_by(&key));
    record!(r, "keyed", client.flow_key(3));
    record!(r, "keyed", client.flow(3).read_bytes().read());
}

async fn paths(r: &mut Recorder) {
    let client = traits::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "traits", client.g1().m1().call());
    record!(r, "traits", client.gpio(4).set_high().call());
    record!(r, "traits", client.periph(3).channel(7).run().call());
    record!(r, "traits", client.periph(3).channel(7).read_gain().read());
    record!(r, "traits", client.periph(3).channel_valid_indices().read());
    record!(r, "traits", client.i2c().i2c_write(0x55).call());
    record!(r, "traits", client.i2c().i2c_monitor().call());

    let client = boot::Client {
        cmd: r.commander.clone(),
    };
    record!(r, "boot", client.boot_state().call());
    let into = global_boot_api::BootTarget::Updater;
    record!(r, "boot", client.reboot(into).call());

    let cmd = r.commander.clone();
    let client = channel::ChannelClient {
        index_chain: ww_client_server::resource_path([1, 200]).to_vec(),
        cmd: cmd.for_level(),
    };
    record!(r, "channel", client.read().call());
}

fn parse(golden: &str) -> BTreeMap<String, String> {
    golden
        .lines()
        .map(|line| {
            let (name, bytes) = line.rsplit_once(" = ").expect("`api: call = bytes`");
            (name.to_string(), bytes.to_string())
        })
        .collect()
}

#[tokio::test]
async fn client_requests() {
    let mut r = Recorder::new();
    methods(&mut r).await;
    args(&mut r).await;
    properties(&mut r).await;
    streams(&mut r).await;
    paths(&mut r).await;

    for (api, max_len) in [
        ("credit_sink", credit_sink::generated::MAX_LEN),
        ("streams", streams::generated::MAX_LEN),
        ("streams_reliable", streams_reliable::generated::MAX_LEN),
        ("traits", traits::generated::MAX_LEN),
    ] {
        let max_len = max_len.expect("every type of it is bounded");
        let of_api = r
            .requests
            .iter()
            .filter(|(name, _)| name.split_once(':').is_some_and(|(of, _)| of == api));
        for (name, bytes) in of_api {
            assert!(bytes.len() / 2 <= max_len, "{name}: at most {max_len}");
        }
    }

    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("client_requests.txt");
    let mut golden = parse(&std::fs::read_to_string(&file).unwrap_or_default());
    if std::env::var("DISPATCH_GOLDEN").as_deref() == Ok("update") {
        for (name, bytes) in &r.requests {
            golden.entry(name.clone()).or_insert_with(|| bytes.clone());
        }
        let mut text = String::new();
        for (name, bytes) in &golden {
            writeln!(text, "{name} = {bytes}").expect("a String takes everything");
        }
        std::fs::write(&file, text).expect("writable golden file");
    }
    assert_eq!(r.requests, golden);
}
