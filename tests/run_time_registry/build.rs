//! Compiles the C firmware and the Arduino sketch of the tests against the headers a user gets; warnings are errors.

fn main() {
    let header = "../../crates/device/ww_registry_c/include";
    let library = "../../arduino/WireWeaver/src";
    for path in ["c", header, library] {
        println!("cargo::rerun-if-changed={path}");
    }
    let mut c = cc::Build::new();
    c.include(header)
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .flag("-pedantic")
        .flag("-Wconversion");
    c.clone()
        .std("c99")
        .file("c/oven.c")
        .file("c/lab.c")
        .compile("oven");
    // no C++ standard library: a board may have none
    c.cpp(true)
        .cpp_link_stdlib(None)
        .std("c++11")
        .flag("-fno-exceptions")
        .flag("-fno-rtti")
        // a board whose delay() calls yield()
        .define("ARDUINO_ARCH_SAMD", None)
        .include("c")
        .include(library)
        .file("c/sketch.cpp")
        .compile("sketch");
}
