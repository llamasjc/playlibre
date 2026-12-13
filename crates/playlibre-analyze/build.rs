use std::path::Path;

fn main() {
    let luau = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/luau-analysis");
    let mut build = cc::Build::new();
    build.cpp(true).std("c++17").warnings(false);
    build.define("LUA_API", "extern \"C\"").define("LUA_VECTOR_SIZE", "3");
    for dir in ["Analysis", "Ast", "Common", "Config", "Compiler", "Bytecode", "VM"] {
        build.include(luau.join(dir).join("include"));
    }
    let src = luau.join("Analysis/src");
    let mut files: Vec<_> = std::fs::read_dir(&src)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "cpp"))
        .collect();
    files.sort();
    build.files(files).file("src/analyze.cpp");
    build.compile("luauanalysis");
    println!("cargo:rerun-if-changed=src/analyze.cpp");
    println!("cargo:rerun-if-changed={}", luau.display());
}
