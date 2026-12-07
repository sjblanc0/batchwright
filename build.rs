fn main() {
    println!("cargo:rerun-if-changed=schema/batchwright.capnp");
    capnpc::CompilerCommand::new()
        .src_prefix("schema")
        .file("schema/batchwright.capnp")
        .run()
        .expect("failed to compile schema/batchwright.capnp");
}
