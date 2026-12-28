fn main() {
    println!("cargo:rerun-if-changed=../src/rpc.bin");
    let mut config = connectrpc_build::CodeGenConfig::default();
    config
        .type_attributes
        .push((".".into(), "#[serde(deny_unknown_fields)]".into()));
    connectrpc_build::Config::new()
        .buffa_config(config)
        .files(&["rpc.proto"])
        .descriptor_set("../src/rpc.bin")
        .generate_json(true)
        .include_file("_connectrpc.rs")
        .compile()
        .expect("generate service bindings");
}
