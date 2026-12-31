//! The C examples of `docs/c.md`, `docs/advanced/c_readers.md` and `docs/advanced/c_requantize.md`: each program is
//! built with every warning an error, run, and its output written where the pages show it.

use shrink_wrap::fixed_layout::{FixedLayout, write_c_header};
use shrink_wrap::prelude::*;
use std::path::{Path, PathBuf};
use std::process::Command;

// --8<-- [start:types]
#[derive_shrink_wrap(borrowed, fixed_layout, derive(Clone, Copy, Debug, PartialEq))]
pub struct Inner {
    pub id: u8,
}

#[derive_shrink_wrap(borrowed, fixed_layout, derive(Clone, Copy, Debug, PartialEq))]
pub struct Header {
    pub urgent: bool,
    pub retries: U3,
    pub count: u16,
    pub inner: Inner,
    pub extra: Option<u16>,
}
// --8<-- [end:types]

/// Builds `tests/book/<program>` with the runtime and the generated header, runs it and returns what it printed.
fn run(program: &str) -> String {
    let krate = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("book");
    std::fs::create_dir_all(&out).expect("a scratch directory");

    // --8<-- [start:header]
    let mut header = String::new();
    write_c_header(
        &mut header,
        "DEMO_H",
        "demo_",
        &[Inner::write_c, Header::write_c],
    )
    .expect("a String takes any text");
    // --8<-- [end:header]
    std::fs::write(out.join("demo.h"), header).expect("the header is written");

    let exe = out.join(program);
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let build = Command::new(&cc)
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic"])
        .args(["-Wconversion", "-Wsign-conversion"])
        .arg("-I")
        .arg(krate)
        .arg("-I")
        .arg(&out)
        .arg("-o")
        .arg(&exe)
        .arg(krate.join("tests/book").join(format!("{program}.c")))
        .arg(krate.join("shrink_wrap.c"))
        .arg(krate.join("sw_requantize.c"))
        .output()
        .expect("a C compiler (`CC` or `cc`)");
    assert!(
        build.status.success(),
        "{program} doesn't build:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe).output().expect("the program runs");
    assert!(run.status.success(), "{program} failed");
    String::from_utf8(run.stdout).expect("printable output")
}

#[test]
fn book_output_write_and_read() {
    let out = run("write_read");
    assert_eq!(out, "D0 A4 01 68 69 02\n1 5 420 hi\n");
    book_outputs::check("c/write_read.txt", &out);
}

#[test]
fn book_output_read_header() {
    let out = run("read_header");
    assert_eq!(
        out,
        "count 4660\ninner id 9\nextra BEEF\ncut off after 4 bytes: refused, view length 0\n"
    );
    book_outputs::check("c/read_header.txt", &out);
}

#[test]
fn book_output_requantize() {
    let out = run("requantize");
    assert_eq!(out, "12\n");
    book_outputs::check("c/requantize.txt", &out);
}
