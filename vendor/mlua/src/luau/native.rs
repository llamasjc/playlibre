//! Native code shared by every VM in the process, found by the bytecode it
//! was made from.

use std::collections::HashSet;
use std::os::raw::c_int;
use std::sync::{Mutex, OnceLock};

unsafe extern "C-unwind" {
    fn mlua_codegen_create_shared(state: *mut ffi::lua_State);
    fn mlua_codegen_compile_module(state: *mut ffi::lua_State, idx: c_int, id: *const u8) -> c_int;
}

/// The name native code for `bytecode` goes by.
pub fn module_id(bytecode: &[u8]) -> [u8; 16] {
    let hash = blake3::hash(bytecode);
    let mut id = [0; 16];
    id.copy_from_slice(&hash.as_bytes()[..16]);
    id
}

fn ready() -> &'static Mutex<HashSet<[u8; 16]>> {
    static READY: OnceLock<Mutex<HashSet<[u8; 16]>>> = OnceLock::new();
    READY.get_or_init(Default::default)
}

/// Whether some VM has made native code for `id`, so binding it is cheap.
pub fn is_ready(id: &[u8; 16]) -> bool {
    ready().lock().unwrap_or_else(|e| e.into_inner()).contains(id)
}

pub(crate) unsafe fn create(state: *mut ffi::lua_State) {
    unsafe { mlua_codegen_create_shared(state) }
}

pub(crate) unsafe fn compile(state: *mut ffi::lua_State, idx: c_int, id: &[u8; 16]) {
    if unsafe { mlua_codegen_compile_module(state, idx, id.as_ptr()) } <= 1 {
        let mut ready = ready().lock().unwrap_or_else(|e| e.into_inner());
        if ready.len() >= 1 << 16 {
            ready.clear();
        }
        ready.insert(*id);
    }
}
