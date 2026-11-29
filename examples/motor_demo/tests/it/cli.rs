//! The `motor_demo` command as a person runs it.

use std::process::Command;

/// Runs `motor_demo` with `args`, in an environment of its own, and returns what it prints.
fn motor_demo(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_motor_demo"))
        .args(args)
        .env_clear()
        .output()
        .expect("runs");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8")
}

#[test]
fn list_shows_every_property_by_level() {
    let list = motor_demo(&["list", "--color", "never"]);
    assert!(list.starts_with("foc (25000 Hz)\n  i_a "), "{list}");
    assert!(list.contains("telemetry (50 Hz)"), "{list}");
    assert_eq!(list.lines().count(), 3 + 52, "{list}");
}

#[test]
fn version_names_the_commit() {
    let version = motor_demo(&["--version"]);
    assert!(version.starts_with("motor_demo 0.1.0 ("), "{version}");
}

/// A device in the process, observed for a moment: how many rows come depends on the PC, the tables don't.
#[test]
fn observe_prints_the_tables() {
    let out = motor_demo(&[
        "observe",
        "--compare",
        "--duration",
        "300ms",
        "--every",
        "100ms",
        "--color",
        "never",
    ]);
    assert!(out.starts_with("Observing sim time ×1;"), "{out}");
    assert!(out.contains("StreamData/s"), "{out}");
    assert!(out.contains("\nTotal\n"), "{out}");
    assert!(out.contains("control.speed_electrical"), "{out}");
}
