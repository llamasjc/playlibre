fn main() {
    println!("cargo:rerun-if-changed=src/luau/shared_codegen.cpp");
    if std::env::var_os("CARGO_FEATURE_LUAU_JIT").is_none() {
        return;
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .warnings(false)
        .file("src/luau/shared_codegen.cpp")
        .compile("mlua_shared_codegen");
}
