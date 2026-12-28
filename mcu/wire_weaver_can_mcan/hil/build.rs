fn main() {
    println!("cargo:rustc-link-arg=--nmagic");
    println!("cargo:rustc-link-arg=-Tlink.x"); // provided by cortex-m-rt
    println!("cargo:rustc-link-arg=-Tdefmt.x");
}
