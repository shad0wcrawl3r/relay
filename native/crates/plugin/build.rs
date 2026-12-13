//! Compiles the plugin protocol with protox, so no protoc is needed.

fn main() {
    let proto = "proto/relay_plugin.proto";
    println!("cargo:rerun-if-changed={proto}");
    let fds = protox::compile([proto], ["proto"]).expect("compiling the plugin proto");
    tonic_prost_build::configure().compile_fds(fds).expect("generating the plugin gRPC code");
}
