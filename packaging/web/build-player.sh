#!/usr/bin/env bash
# Builds PlayLibre for web browsers (crates/playlibre-web): the files the
# website's /play/ page loads to play a game without the app.
#
#   bash packaging/web/build-player.sh [out-dir]     (default: target/web-player)
#
# With WEB_PLAYER_QUICK=1 it builds the same code in a third of the time, but
# bigger and slower: enough to see whether it builds and plays (CI does).
#
# WEB_PLAYER_PART=webgl or =webgpu builds one of the two players only (webgl
# comes with the fonts), so a release can build them on two computers. Each
# comes in two kinds: one that uses other processor cores too (..._threads),
# for browsers that share memory between them, and one for the rest.
# WEB_PLAYER_KIND=plain or =threads builds one of those only.
#
# It needs Rust (the toolchain in rust-toolchain or 1.97+), git and curl, on
# Linux x86_64. Luau, the scripting language, is C++, and a browser has no C
# library, so the first run also downloads the WASI SDK (a clang and C
# library for WebAssembly) and builds the C++ exception support it lacks
# from LLVM's sources; both are kept in ~/.cache/playlibre-web-tools (or
# $PLAYLIBRE_WEB_TOOLS) for next time. They stay out of target/ because the
# release's Rust cache saves target/ with every file it doesn't know removed,
# which left an LLVM folder with no sources in it.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/target/web-player}"
tools="${PLAYLIBRE_WEB_TOOLS:-$HOME/.cache/playlibre-web-tools}"
WASI_SDK_VERSION=30
BINARYEN_VERSION=128
LLVM_TAG=llvmorg-21.1.8
mkdir -p "$tools" "$out"
out="$(cd "$out" && pwd)"

sdk="$tools/wasi-sdk-$WASI_SDK_VERSION.0-x86_64-linux"
if [ ! -x "$sdk/bin/clang" ] || [ ! -f "$sdk/share/wasi-sysroot/lib/wasm32-wasip1/libc++.a" ]; then
    echo "== Downloading WASI SDK $WASI_SDK_VERSION"
    rm -rf "$sdk"
    curl -fsSL --retry 3 "https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-$WASI_SDK_VERSION/wasi-sdk-$WASI_SDK_VERSION.0-x86_64-linux.tar.gz" \
        | tar xz -C "$tools"
fi
sysroot="$sdk/share/wasi-sysroot"
libs="$sysroot/lib/wasm32-wasip1"

threads_libs="$sysroot/lib/wasm32-wasip1-threads"

# C++ exceptions for WebAssembly: the WASI SDK's libc++abi is built without
# them, but Luau's parser reports mistakes in scripts by throwing.
cxxabi_sources=(cxa_aux_runtime cxa_default_handlers cxa_demangle cxa_exception_storage cxa_guard cxa_handlers
    cxa_vector cxa_virtual stdlib_exception stdlib_stdexcept stdlib_typeinfo stdlib_new_delete
    abort_message fallback_malloc private_typeinfo cxa_exception cxa_personality)
exceptions() {
    local eh="$1" libs="$2" target="$3"
    shift 3
    [ ! -f "$eh/libcxxabi_eh.a" ] || return 0
    echo "== Building C++ exception support ($LLVM_TAG, $target)"
    src="$tools/llvm-$LLVM_TAG"
    # Fetch LLVM again unless every source this needs is there: a half-saved
    # or half-downloaded copy has the folders without the files.
    complete=1
    for f in "${cxxabi_sources[@]}"; do
        [ -f "$src/libcxxabi/src/$f.cpp" ] || complete=0
    done
    [ -f "$src/libunwind/src/Unwind-wasm.c" ] && [ -d "$src/libcxx/include" ] || complete=0
    if [ "$complete" = 0 ]; then
        rm -rf "$src"
        git clone -q --depth 1 --filter=blob:none --sparse --branch "$LLVM_TAG" https://github.com/llvm/llvm-project.git "$src"
        git -C "$src" sparse-checkout set libcxxabi libunwind libcxx/include libcxx/src
    fi
    rm -rf "$eh" && mkdir -p "$eh/obj"
    flags=("--target=$target" "--sysroot=$sysroot" -O2 -DNDEBUG -fwasm-exceptions -mllvm -wasm-enable-sjlj
        -D_LIBCPP_BUILDING_LIBRARY -D_LIBCXXABI_BUILDING_LIBRARY -DLIBCXXABI_NON_DEMANGLING_TERMINATE "$@"
        -I "$src/libcxxabi/include" -I "$src/libcxx/src" -I "$src/libcxx/src/include" -I "$src/libunwind/include")
    for f in "${cxxabi_sources[@]}"; do
        "$sdk/bin/clang++" "${flags[@]}" -std=c++23 -c "$src/libcxxabi/src/$f.cpp" -o "$eh/obj/$f.o"
    done
    "$sdk/bin/clang" "${flags[@]}" -std=c11 -D_LIBUNWIND_HIDE_SYMBOLS \
        -c "$src/libunwind/src/Unwind-wasm.c" -o "$eh/obj/Unwind-wasm.o"
    # Luau's build asks for libstdc++; the WASI SDK's is called libc++.
    ln -sf "$libs/libc++.a" "$eh/libstdc++.a"
    "$sdk/bin/llvm-ar" rcs "$eh/libcxxabi_eh.a" "$eh"/obj/*.o
}
eh="$tools/eh-$LLVM_TAG"
threads_eh="$tools/eh-threads-$LLVM_TAG"
exceptions "$eh" "$libs" wasm32-wasip1 -D_LIBCXXABI_HAS_NO_THREADS -D_LIBCPP_HAS_NO_THREADS -D_LIBUNWIND_HAS_NO_THREADS

binaryen="$tools/binaryen-version_$BINARYEN_VERSION"
if [ ! -x "$binaryen/bin/wasm-opt" ]; then
    echo "== Downloading Binaryen $BINARYEN_VERSION"
    rm -rf "$binaryen"
    curl -fsSL --retry 3 "https://github.com/WebAssembly/binaryen/releases/download/version_$BINARYEN_VERSION/binaryen-version_$BINARYEN_VERSION-x86_64-linux.tar.gz" \
        | tar xz -C "$tools"
fi

# The same wasm-bindgen as Cargo.lock, or the page and the module disagree.
bindgen_version="$(grep -A1 '^name = "wasm-bindgen"$' "$root/Cargo.lock" | sed -n 's/^version = "\(.*\)"/\1/p')"
if ! wasm-bindgen --version 2>/dev/null | grep -q " $bindgen_version\$"; then
    echo "== Installing wasm-bindgen $bindgen_version"
    bindgen="$tools/wasm-bindgen-$bindgen_version-x86_64-unknown-linux-musl"
    if [ ! -x "$bindgen/wasm-bindgen" ]; then
        rm -rf "$bindgen"
        curl -fsSL --retry 3 "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$bindgen_version/$(basename "$bindgen").tar.gz" \
            | tar xz -C "$tools"
    fi
    export PATH="$bindgen:$PATH"
fi
rustup target add wasm32-unknown-unknown >/dev/null

echo "== Building the browser player"
export CC_wasm32_unknown_unknown="$sdk/bin/clang"
export CXX_wasm32_unknown_unknown="$sdk/bin/clang++"
export AR_wasm32_unknown_unknown="$sdk/bin/llvm-ar"
# Luau runs its errors on longjmp, made of WebAssembly exceptions, like its parser's.
luau_flags="--sysroot=$sysroot -fwasm-exceptions -DLUA_USE_LONGJMP=1 -mllvm -wasm-enable-sjlj -D_WASI_EMULATED_PROCESS_CLOCKS -msimd128"
rust_flags="--cfg getrandom_backend=\"wasm_js\" -l static=cxxabi_eh -l static=c -l static=setjmp -l static=wasi-emulated-process-clocks"

# Rust's own library has to be built for threads as well, with a wait that
# doesn't sleep on the page's main thread, where browsers don't allow it.
# That is a change to one version of Rust, so it is always built with that.
THREADS_RUST=1.97.1
threads_std() {
    local -x RUSTUP_TOOLCHAIN="$THREADS_RUST"
    std="$tools/std-$THREADS_RUST/library"
    rustup toolchain install "$THREADS_RUST" --profile minimal --no-self-update -c rust-src -t wasm32-unknown-unknown >/dev/null
    cmp -s "$root/packaging/web/std-wait.patch" "$std/patched" && return 0
    rm -rf "$(dirname "$std")" && mkdir -p "$(dirname "$std")"
    cp -r "$(rustc --print sysroot)/lib/rustlib/src/rust/library" "$std"
    patch -s -p1 -d "$std" < "$root/packaging/web/std-wait.patch"
    cp "$root/packaging/web/std-wait.patch" "$std/patched"
}
cd "$root"
quick="${WEB_PLAYER_QUICK:-}"
if [ -n "$quick" ]; then
    export CARGO_PROFILE_WEB_LTO=false CARGO_PROFILE_WEB_CODEGEN_UNITS=16
fi
features=(--enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext
    --enable-mutable-globals --enable-reference-types --enable-multivalue --enable-exception-handling --enable-threads)
compress() {
    local pids=() pid
    for f in "$@"; do
        gzip -9kf "$f" & pids+=($!)
        zstd -19 -qf "$f" & pids+=($!)
        if command -v brotli >/dev/null; then brotli -q 11 -f "$f" & pids+=($!); fi
    done
    for pid in "${pids[@]}"; do wait "$pid"; done
}
finish() {
    local name="$1" wasm="$out/$1_bg.wasm"
    "$binaryen/bin/wasm-opt" -O3 --low-memory-unused "${features[@]}" "$wasm" -o "$wasm.opt"
    mv "$wasm.opt" "$wasm"
    echo "export const WASM_SIZE = $(stat -c %s "$wasm");" >> "$out/$name.js"
    compress "$wasm" "$out/$name.js"
}
finishing=()
build() {
    local kind="$1" name="$2" target="${CARGO_TARGET_DIR:-target}"
    shift 2
    if [ "$kind" = threads ]; then
        target="$target/web-threads"
        name="${name}_threads"
        exceptions "$threads_eh" "$threads_libs" wasm32-wasip1-threads -pthread
        threads_std
        RUSTUP_TOOLCHAIN="$THREADS_RUST" RUSTC_BOOTSTRAP=1 __CARGO_TESTS_ONLY_SRC_ROOT="$std" \
            LUAU_CXXFLAGS="--target=wasm32-wasip1-threads -pthread $luau_flags" \
            CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="$rust_flags -C target-feature=+simd128,+atomics,+bulk-memory -L $threads_eh -L $threads_libs -C link-arg=--shared-memory -C link-arg=--import-memory -C link-arg=--max-memory=4294967296 -C link-arg=--export=__wasm_init_tls -C link-arg=--export=__tls_size -C link-arg=--export=__tls_align -C link-arg=--export=__tls_base" \
            cargo build -Z build-std=std,panic_abort --target-dir "$target" --locked --profile web -p playlibre-web --target wasm32-unknown-unknown "$@"
    else
        LUAU_CXXFLAGS="--target=wasm32-wasip1 $luau_flags" \
            CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="$rust_flags -C target-feature=+simd128 -L $eh -L $libs" \
            cargo build --locked --profile web -p playlibre-web --target wasm32-unknown-unknown "$@"
    fi
    local built="$target/wasm32-unknown-unknown/web/playlibre_web"
    "$binaryen/bin/wasm-opt" "${features[@]}" --translate-to-exnref "$built.wasm" -o "$built.exnref.wasm"
    wasm-bindgen --target web --no-typescript --out-dir "$out" --out-name "$name" "$built.exnref.wasm"
    local wasm="$out/${name}_bg.wasm"
    if [ -n "$quick" ]; then
        echo "export const WASM_SIZE = $(stat -c %s "$wasm");" >> "$out/$name.js"
        return
    fi
    finish "$name" &
    finishing+=($!)
}
part="${WEB_PLAYER_PART:-all}"
kinds="${WEB_PLAYER_KIND:-plain threads}"
if [ "$part" != webgpu ]; then
    for kind in $kinds; do build "$kind" playlibre_web; done
    fonts=("$out/NotoSansSC-Regular.otf" "$out/NotoSansJP-Regular.otf" "$out/NotoSansKR-Regular.otf" "$out/emoji.bin")
    cp "$root"/crates/playlibre/assets/fonts/NotoSans{SC,JP,KR}-Regular.otf "$root/crates/playlibre/assets/emoji/emoji.bin" "$out/"
    if [ -z "$quick" ]; then compress "${fonts[@]}"; fi
    mkdir -p "$out/pictures"
    grep -o 'picture!("[^"]*")' "$root/crates/playlibre-engine/src/pictures.rs" | cut -d'"' -f2 \
        | sed "s#^\.\./#$root/crates/playlibre-engine/#" | xargs cp -t "$out/pictures/"
fi
if [ "$part" != webgl ]; then
    for kind in $kinds; do build "$kind" playlibre_web_webgpu --no-default-features --features webgpu; done
fi
for pid in "${finishing[@]}"; do wait "$pid"; done
echo "== Done: $(du -sh "$out" | cut -f1) in $out"
ls -l "$out"
