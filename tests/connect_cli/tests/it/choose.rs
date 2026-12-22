use std::fs::File;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};

const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ENTER: &[u8] = b"\r";
const CTRL_C: &[u8] = b"\x03";

fn connect_cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_connect_cli"));
    command.env("TERM", "xterm").env("NO_COLOR", "1");
    command
}

/// Waits until `child` reads keys one by one: before that its terminal is in line mode, which takes a Ctrl+C for
/// itself and passes nothing on.
fn wait_for_raw_mode(master: &File, child: &mut Child) {
    while tcgetattr(master)
        .unwrap()
        .local_modes
        .contains(LocalModes::ICANON)
    {
        assert_eq!(
            child.try_wait().unwrap(),
            None,
            "ended before it read a key"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Runs the command on a pty and presses each key once the list is drawn again; all it wrote, and its exit status.
fn at_terminal(keys: &[&[u8]]) -> (String, ExitStatus) {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let size = Winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    tcsetwinsize(&master, size).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = File::options()
        .read(true)
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    let mut child = connect_cli()
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .spawn()
        .unwrap();

    let mut master = File::from(master);
    let mut output = vec![];
    let mut keys = keys.iter();
    let mut drawn = 0;
    let mut buffer = [0; 1024];
    // reading fails once the command closed its side
    while let Ok(n @ 1..) = master.read(&mut buffer) {
        output.extend_from_slice(&buffer[..n]);
        // the last row of the list is the last thing drawn before it waits for a key
        let rows = String::from_utf8_lossy(&output)
            .matches("usb 003-3\r\n")
            .count();
        if rows > drawn {
            drawn = rows;
            if let Some(key) = keys.next() {
                wait_for_raw_mode(&master, &mut child);
                master.write_all(key).unwrap();
            }
        }
    }
    let text = String::from_utf8(output).unwrap();
    (text, child.wait().unwrap())
}

#[test]
fn arrow_keys_choose_a_device() {
    let (output, status) = at_terminal(&[DOWN, DOWN, UP, ENTER]);
    assert!(output.contains("3 devices match, choose one"), "{output}");
    assert!(output.contains("> A1  kitchen"), "{output}");
    assert!(output.contains("> C3"), "{output}");
    assert!(output.ends_with("connected to B2\r\n"), "{output}");
    assert!(status.success(), "{output}");
}

#[test]
fn ctrl_c_ends_without_a_device() {
    let (output, status) = at_terminal(&[CTRL_C]);
    assert!(output.contains("cancelled, no device chosen"), "{output}");
    assert_eq!(status.code(), Some(1), "{output}");
}

#[test]
fn without_a_terminal_the_flag_is_named() {
    let output = connect_cli().stdin(Stdio::null()).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "Error: 3 devices match, only one can be used:\n  \
         A1  kitchen  Thermometer  usb 003-1\n  \
         B2  garden   Thermometer  usb 003-2\n  \
         C3           Thermometer  usb 003-3\n\
         choose one with -d SERIAL or THERMOMETER_DEVICE=SERIAL\n"
    );
}
