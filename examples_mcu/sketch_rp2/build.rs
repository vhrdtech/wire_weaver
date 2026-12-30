//! Puts the memory map of the board that the features choose where the linker finds it, as `memory.x`.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=pico.x");
    println!("cargo:rerun-if-changed=pico2.x");
    println!("cargo:rerun-if-changed=build.rs");

    let is_pico = env::var_os("CARGO_FEATURE_PICO").is_some();
    let memory: &[u8] = if is_pico {
        include_bytes!("pico.x")
    } else {
        include_bytes!("pico2.x")
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets it"));
    std::fs::write(out.join("memory.x"), memory).expect("OUT_DIR is writable");
    println!("cargo:rustc-link-search={}", out.display());

    println!("cargo:rustc-linker=flip-link"); // a stack that is too deep faults instead of overwriting the statics
    println!("cargo:rustc-link-arg=--nmagic");
    println!("cargo:rustc-link-arg=-Tlink.x");
    if is_pico {
        println!("cargo:rustc-link-arg=-Tlink-rp.x"); // the second stage of the boot, from embassy-rp
    }
    if env::var_os("CARGO_FEATURE_USB").is_some() {
        println!("cargo:rustc-link-arg=-Tdefmt.x");
    }
}
