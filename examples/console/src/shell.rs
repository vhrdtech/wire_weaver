//! The text the simulated shell prints: a boot log and frames of a `top`-like view, generated from a fixed seed so
//! every run prints the same bytes.

use std::fmt::Write;

/// Lines of the boot log.
const DMESG_LINES: u32 = 240;
/// Rows of tasks in one `top` frame.
const TOP_ROWS: u32 = 18;

/// Messages of the boot log; `{}` takes a number that changes from line to line.
const MESSAGES: [&str; 12] = [
    "usb 1-{}: new high-speed USB device number {} using xhci_hcd",
    "usb 1-{}: New USB device found, idVendor=0483, idProduct=5740, bcdDevice= 2.00",
    "usb 1-{}: Product: WireWeaver console {}",
    "cdc_acm 1-{}:1.0: ttyACM{}: USB ACM device",
    "EXT4-fs (mmcblk0p{}): mounted filesystem with ordered data mode. Quota mode: none.",
    "random: crng init done, {} bits of entropy",
    "eth0: link up, 100Mbps, full-duplex, lpa 0x{}",
    "clocksource: Switched to clocksource arch_sys_counter, {} ns resolution",
    "systemd[1]: Started Journal Service (pid {}).",
    "systemd[1]: Mounted /boot from partition {}.",
    "audit: type=1130 audit({}.512:2): pid=1 uid=0 msg='unit=systemd-udevd comm=\"systemd\" res=success'",
    "watchdog: watchdog0: timeout {} sec, nowayout=0",
];

/// Names of the tasks `top` shows.
const TASKS: [&str; 9] = [
    "systemd",
    "kworker/0:1",
    "sshd",
    "bash",
    "ww-console",
    "journald",
    "udevd",
    "rcu_sched",
    "top",
];

/// A small linear congruential generator: the same numbers on every run, no dependency.
struct Lcg(u32);

impl Lcg {
    fn next(&mut self, below: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % below
    }
}

/// The boot log, as `dmesg` prints it.
pub fn dmesg() -> String {
    let mut rng = Lcg(1);
    let mut out = String::new();
    let mut us: u32 = 0;
    for i in 0..DMESG_LINES {
        us += 200 + rng.next(30_000);
        let msg = MESSAGES[(i as usize * 7 + rng.next(3) as usize) % MESSAGES.len()];
        let line = msg.replacen("{}", &(1 + rng.next(4)).to_string(), 1);
        let line = line.replacen("{}", &rng.next(4096).to_string(), 1);
        _ = writeln!(out, "[{:5}.{:06}] {line}", us / 1_000_000, us % 1_000_000);
    }
    out
}

/// `frames` screens of `top`: each starts with the escape codes that move the cursor home and clear the screen
/// below it, then redraws every row.
pub fn top(frames: u16) -> String {
    let mut rng = Lcg(7);
    let mut out = String::new();
    for frame in 0..u32::from(frames) {
        out.push_str("\x1b[H\x1b[J");
        let load = 40 + rng.next(30);
        _ = writeln!(
            out,
            "top - 12:{:02}:{:02} up 3 days,  2:{:02},  1 user,  load average: 0.{load}, 0.{}, 0.{}",
            frame / 60 % 60,
            frame % 60,
            frame % 60,
            load + 3,
            load + 7
        );
        _ = writeln!(
            out,
            "Tasks: {:3} total,   1 running, {:3} sleeping,   0 stopped,   0 zombie",
            96 + rng.next(4),
            95 + rng.next(4)
        );
        _ = writeln!(
            out,
            "%Cpu(s): {:4.1} us,  {:3.1} sy,  0.0 ni, {:4.1} id,  0.0 wa,  0.0 hi,  0.1 si",
            f64::from(rng.next(200)) / 10.0,
            f64::from(rng.next(50)) / 10.0,
            f64::from(700 + rng.next(250)) / 10.0
        );
        _ = writeln!(
            out,
            "MiB Mem :    480.2 total,    {:5.1} free,    {:5.1} used,    112.4 buff/cache",
            f64::from(1800 + rng.next(100)) / 10.0,
            f64::from(1800 + rng.next(100)) / 10.0
        );
        out.push('\n');
        out.push_str(
            "  PID USER      PR  NI    VIRT    RES    SHR S  %CPU  %MEM     TIME+ COMMAND\n",
        );
        for row in 0..TOP_ROWS {
            let task = TASKS[(row as usize) % TASKS.len()];
            _ = writeln!(
                out,
                "{:5} {:<8}  20   0 {:7} {:6} {:6} {} {:5.1} {:5.1}   0:{:02}.{:02} {task}",
                100 + row * 37,
                if row % 3 == 0 { "root" } else { "user" },
                8000 + row * 512,
                2000 + rng.next(500),
                1500 + row * 16,
                if row == 0 { 'R' } else { 'S' },
                f64::from(rng.next(120)) / 10.0,
                f64::from(row * 3 + 4) / 10.0,
                row + frame / 30,
                rng.next(100)
            );
        }
    }
    out
}
