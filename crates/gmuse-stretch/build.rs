//! Signalsmith Stretch is a header-only C++ library, built here with `cc` through a small C
//! interface of our own, `cpp/wrapper.cpp`, so no bindings are generated and no libclang is needed.
//! The same arrangement as vimtracker's `vt-stretch`, which this is taken from (#482).

fn main() {
    println!("cargo::rerun-if-changed=cpp");
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .file("cpp/wrapper.cpp")
        .include("cpp")
        // Its own README: optimised even in debug builds, as it's up to ten times slower without.
        .opt_level(2)
        .warnings(false)
        .compile("gmuse_signalsmith_stretch");
}
