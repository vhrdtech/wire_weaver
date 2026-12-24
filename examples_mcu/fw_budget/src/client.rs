//! The client for firmware (CLT-14), blocking and async, on Cortex-M0+ (`thumbv6m-none-eabi`) at `fw-z` and `fw-3`:
//!
//! - flash: `qemu-flash-client`, the bootloader of `examples/boot_loader` over packets and over a serial line, against
//!   an image without it, and in a board that serves too; `qemu-flash-async-client`, a loop with a task that fetches
//!   the image, alone and as a peer in an async server; what one more method costs; and the client itself, which is an image
//!   that calls 8 methods without those methods and without the runtime: no bootloader and no task is in it;
//! - flash of one stream, observed property or sink on top of an async client;
//! - instructions, stack and memory of each step of `qemu-client` and `qemu-async-client`, which fail when an answer
//!   is wrong. The Cortex-M0+ build runs on QEMU's Cortex-M3: the same instructions, though not the same cycles.
//!
//! Fails when a client is larger than its [Images::limits]: 3 % above the sizes of 0.20.1. They
//! are raised on purpose, in the change that adds the bytes (streams, sinks), never to get a run green.

use crate::steps::{TARGET, built, elf, steps};
use crate::{Filter, Res};
use std::path::Path;

const PROFILES: [&str; 2] = ["fw-z", "fw-3"];

/// The images of a front end.
struct Images {
    flash: &'static str,
    run: &'static str,
    /// What the bench prints at its end.
    ok: &'static str,
    /// The feature the images need.
    feature: &'static str,
    /// The most flash of client and bootloader in bytes, one line per profile of [PROFILES]: alone, in a serving board.
    limits: [[i64; 2]; 2],
    routes: &'static [RouteImage],
}

/// An image with one stream, observed property or sink.
struct RouteImage {
    what: &'static str,
    feature: &'static str,
    limits: [i64; 2],
}

const BLOCKING: Images = Images {
    flash: "qemu-flash-client",
    run: "qemu-client",
    ok: "client: ok",
    feature: "",
    limits: [[20_700, 11_100], [30_200, 18_800]],
    routes: &[],
};
const ASYNC: Images = Images {
    flash: "qemu-flash-async-client",
    run: "qemu-async-client",
    ok: "async client: ok",
    feature: "client-async",
    limits: [[30_800, 19_200], [41_400, 27_600]],
    routes: &ROUTES,
};

/// What the first route of each kind adds to an async client that has none, with the code that all kinds share, and the
/// most it may per profile of [PROFILES].
const ROUTES: [RouteImage; 4] = [
    RouteImage {
        what: "a plain stream",
        feature: "client-stream",
        limits: [11_800, 17_100],
    },
    RouteImage {
        what: "a reliable stream",
        feature: "client-reliable",
        limits: [22_000, 35_400],
    },
    RouteImage {
        what: "an observed property",
        feature: "client-observe",
        limits: [16_800, 24_100],
    },
    RouteImage {
        what: "a credit sink from flash",
        feature: "client-sink",
        limits: [14_000, 19_300],
    },
];

pub fn run(
    root: &Path,
    filter: &Filter,
    qemu_dir: &Path,
    qemu_host: Option<&str>,
    qemu: bool,
) -> Res<()> {
    let mut over = Vec::new();
    for (profile, async_) in filter.pairs(&PROFILES) {
        let (name, images) = if async_ {
            ("async", ASYNC)
        } else {
            ("blocking", BLOCKING)
        };
        println!("\n{TARGET} (Cortex-M0+), {profile}, {name}");
        let flash = |feature: &str| {
            let features = format!("{} {feature}", images.feature);
            built(qemu_dir, profile, images.flash, features.trim())
        };
        let none = flash("client-none")?;
        let server = if async_ {
            flash("client-served")?
        } else {
            built(qemu_dir, profile, "qemu-flash-staged-link", "")?
        };
        let both = flash("client-server")?;
        let calls8 = flash("client-calls8")?;
        let calls16 = flash("client-calls16")?;
        let served8 = flash("client-server client-calls8")?;
        let served16 = flash("client-server client-calls16")?;
        let uart = if async_ {
            None
        } else {
            Some(flash("client-uart")?)
        };
        // last, so that its ELF is there for `--attribute`
        let packets = flash("")?;
        let mut rows = vec![
            ("image without a client: runtime and panic", none),
            ("image of the bootloader, over packets", packets),
            ("client and bootloader, over packets", packets - none),
        ];
        if let Some(uart) = uart {
            rows.push(("image of the bootloader, over a UART", uart));
            rows.push(("the UART framing", uart - packets));
        }
        rows.extend([
            ("image of a board that serves, link included", server),
            ("client and bootloader in that board", both - server),
            ("the client itself, alone", 2 * calls8 - calls16 - none),
            (
                "the client itself, in that board",
                2 * served8 - served16 - server,
            ),
            ("one more method", (calls16 - calls8) / 8),
        ]);
        for (what, bytes) in rows {
            println!("  {what:<46} {bytes:>7} B");
        }
        let at = PROFILES.iter().position(|p| *p == profile);
        let at = at.ok_or("a profile without limits")?;
        let limits = images.limits[at];
        let sizes = [
            ("alone", packets - none),
            ("in a serving board", both - server),
        ];
        for ((place, bytes), limit) in sizes.into_iter().zip(limits) {
            println!(
                "  {:<46} {limit:>7} B",
                format!("limit of client and bootloader, {place}")
            );
            if bytes > limit {
                over.push(format!(
                    "{name} client {place} at {profile}: {bytes} B, {} B over the limit of {limit} B",
                    bytes - limit
                ));
            }
        }
        if !images.routes.is_empty() {
            let without = flash("client-routes")?;
            for route in images.routes {
                let (bytes, limit) = (flash(route.feature)? - without, route.limits[at]);
                println!("  {:<46} {bytes:>7} B, limit {limit} B", route.what);
                if bytes > limit {
                    over.push(format!(
                        "{} at {profile}: {bytes} B, {} B over the limit of {limit} B",
                        route.what,
                        bytes - limit
                    ));
                }
            }
        }
        if qemu {
            built(qemu_dir, profile, images.run, images.feature)?;
            let elf = elf(qemu_dir, profile, images.run);
            steps(root, &elf, qemu_host, images.ok)?;
        }
    }
    if over.is_empty() {
        Ok(())
    } else {
        Err(over.join("\n").into())
    }
}
