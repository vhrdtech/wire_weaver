//! `ww observe`, `stream`, `arm`, `hold`, `lifecycle` and `call` into a module, and what `ww` says when the module is
//! replaced under it (SRV-129).

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mount_module::held::HeldModule;
use mount_module::modules::{HubControl, HubModule, Loaded, TvModule};
use mount_module::rig::RigModule;
use mount_module::tv::{Control, start_ws};
use tests_common::TestDevice;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};

/// Longer than anything here takes: only a test that hangs meets it.
const HANG: Duration = Duration::from_secs(20);

async fn in_time<T>(what: &str, wait: impl Future<Output = T>) -> T {
    let done = tokio::time::timeout(HANG, wait).await;
    done.unwrap_or_else(|_| panic!("{what}: still waiting"))
}

async fn local(test: impl Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(test).await;
}

/// The TV, and what each `ww` started on it gets.
struct Tv {
    _device: TestDevice,
    control: Arc<Mutex<Control>>,
    url: String,
    home: PathBuf,
}

/// What a `ww` that ended left.
struct Ran {
    status: ExitStatus,
    out: String,
    errors: String,
}

impl Tv {
    /// The TV of the test `name`, its slot with `module`.
    fn with(name: &str, module: Loaded) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = listener.local_addr().expect("bound");
        let control = Arc::new(Mutex::new(Control::default()));
        Tv {
            _device: start_ws(listener, control.clone(), module),
            control,
            url: format!("ws://{address}/ww"),
            home: PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ww_mounted_{name}")),
        }
    }

    /// `ww ARGS` on this TV, with a home of its own and without a hub.
    fn start(&self, args: &[&str]) -> Child {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ww_mounted"));
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("WW_") {
                command.env_remove(key);
            }
        }
        command
            .env("WW_HUB", "off")
            .env("WW_OFFLINE", "1")
            .env("WIRE_WEAVER_HOME", &self.home)
            .args(["--no-config", "--websocket", &self.url])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.spawn().expect("ww runs")
    }

    /// `ww ARGS` to its end.
    async fn run(&self, args: &[&str]) -> Ran {
        let ran = in_time("ww ends", self.start(args).wait_with_output()).await;
        let ran = ran.expect("ww ran");
        Ran {
            status: ran.status,
            out: String::from_utf8(ran.stdout).expect("text"),
            errors: String::from_utf8(ran.stderr).expect("text"),
        }
    }

    /// What `ww ARGS` prints, which has to succeed.
    async fn says(&self, args: &[&str]) -> String {
        let ran = self.run(args).await;
        assert!(ran.status.success(), "{args:?}: {}", ran.errors);
        ran.out
    }
}

fn lines(ww: &mut Child) -> Lines<BufReader<ChildStdout>> {
    BufReader::new(ww.stdout.take().expect("piped")).lines()
}

/// The next line that `is` accepts, the ones before it left out.
async fn line_with(lines: &mut Lines<BufReader<ChildStdout>>, text: &str) -> String {
    let found = async {
        while let Some(line) = lines.next_line().await.expect("text") {
            if line.contains(text) {
                return line;
            }
        }
        panic!("ww ended without {text:?}");
    };
    in_time(text, found).await
}

fn hub() -> (Loaded, Arc<Mutex<HubControl>>) {
    let control = Arc::new(Mutex::new(HubControl::default()));
    (Loaded::Hub(HubModule::new(control.clone())), control)
}

#[tokio::test]
async fn ww_observes_a_level_of_a_module() {
    local(async {
        let (module, control) = hub();
        let tv = Tv::with("observe", module);
        let mut ww = tv.start(&["observe", "hub.lamp"]);
        let mut seen = lines(&mut ww);
        line_with(&mut seen, "on: false").await;
        control.lock().unwrap().switch_lamp = true;
        line_with(&mut seen, "on: true").await;
    })
    .await;
}

#[tokio::test]
async fn ww_streams_from_a_module() {
    local(async {
        let (module, control) = hub();
        let tv = Tv::with("stream", module);
        let mut ww = tv.start(&["stream", "hub.ticks"]);
        let mut seen = lines(&mut ww);
        line_with(&mut seen, "streaming").await;
        control.lock().unwrap().ticks.push(7);
        line_with(&mut seen, "7").await;

        // unloaded: `ww` ends and says so
        tv.control.lock().unwrap().next = Some(None);
        let status = in_time("ww ends", ww.wait()).await.expect("ww ran");
        assert_eq!(status.code(), Some(1));
        let mut errors = String::new();
        let stderr = ww.stderr.as_mut().expect("piped");
        stderr.read_to_string(&mut errors).await.expect("text");
        assert!(errors.contains("Close"), "{errors}");
    })
    .await;
}

#[tokio::test]
async fn ww_arms_a_level_of_a_module() {
    local(async {
        let tv = Tv::with("arm", Loaded::Rig(RigModule::default()));
        for (script, code, ended) in [("exit 0", 0, "closed"), ("exit 3", 3, "lost")] {
            let ran = tv
                .run(&["arm", "hub.motor", "--", "sh", "-c", script])
                .await;
            assert_eq!(ran.status.code(), Some(code), "{}", ran.errors);
            let shown = tv.says(&["lifecycle", "show", "hub.motor"]).await;
            assert!(shown.contains(ended), "{shown}");
        }

        // a level that programs arm takes no hold, in a module as on a device
        let refused = tv.run(&["hold", "hub.motor", "--", "true"]).await;
        assert_eq!(refused.status.code(), Some(1));
        assert!(
            refused.errors.contains("armed, not held"),
            "{}",
            refused.errors
        );
    })
    .await;
}

/// The device's own link answers holds, for its own levels: a hold on a level in a module is refused, and the program
/// doesn't run without it (SRV-119).
#[tokio::test]
async fn ww_runs_nothing_without_a_hold_in_a_module() {
    local(async {
        let module = HeldModule::default();
        let others = module.others.clone();
        let tv = Tv::with("hold", Loaded::Held(module));
        let ran = tv.run(&["hold", "hub.motor", "--", "echo", "runs"]).await;
        assert_eq!(ran.status.code(), Some(1));
        assert!(!ran.out.contains("runs"), "{}", ran.out);
        assert!(
            ran.errors.contains("taking the hold on 'hub.motor'")
                && ran.errors.contains("OperationNotSupported"),
            "{}",
            ran.errors
        );
        assert_eq!(others.load(Ordering::SeqCst), 0);
    })
    .await;
}

#[tokio::test]
async fn ww_tests_the_protection_of_a_module() {
    local(async {
        // the signs of life after the write and before the wait are in time, the one after it is not
        let tv = Tv::with("test", Loaded::Rig(RigModule::time_over_at_ping(3)));
        let ran = tv.run(&["lifecycle", "test", "hub.motor", "--yes"]).await;
        assert_eq!(ran.status.code(), Some(0), "{}{}", ran.out, ran.errors);
        assert!(ran.out.contains("enabled"), "{}", ran.out);
    })
    .await;
}

/// Arguments of `ww`, and the module they are for.
type Case = (&'static [&'static str], fn() -> Loaded);

/// The request of each command meets another module than the one `ww` looked into.
#[tokio::test]
async fn ww_says_that_the_module_was_replaced() {
    local(async {
        let line = "Error: the module in `hub` was replaced while the command ran: the request for the old one did \
                    nothing\n";
        let cases: [Case; 5] = [
            (&["call", "hub.add(2, 3)"], || hub().0),
            (&["observe", "hub.lamp"], || hub().0),
            (&["stream", "hub.ticks"], || hub().0),
            (&["arm", "hub.motor", "--", "true"], || Loaded::Rig(RigModule::default())),
            (&["lifecycle", "test", "hub.motor", "--yes"], || {
                Loaded::Rig(RigModule::default())
            }),
        ];
        for (args, module) in cases {
            let tv = Tv::with(&format!("replaced_{}", args[0]), module());
            tv.control.lock().unwrap().overtake = Some(Loaded::Tv(Box::new(TvModule::linked())));
            let ran = tv.run(args).await;
            assert_eq!(ran.status.code(), Some(1), "{args:?}: {}", ran.out);
            assert_eq!(ran.errors, line, "{args:?}");
        }
    })
    .await;
}
