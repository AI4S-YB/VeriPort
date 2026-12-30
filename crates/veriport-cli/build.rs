use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The unoptimized clap-generated augment_subcommands frame alone exceeds
    // MSVC's 1 MiB main stack. Increase the reserve only for the debug CLI.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && env::var("PROFILE").as_deref() == Ok("debug")
    {
        println!("cargo:rustc-link-arg-bin=veriport=/STACK:4194304");
    }
}
