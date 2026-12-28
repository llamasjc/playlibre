#![allow(unsafe_code)]

#[cfg(unix)]
pub use unix::catch;

#[cfg(windows)]
pub use windows::catch;

#[cfg(not(any(unix, windows)))]
pub fn catch(_: &std::path::Path) {}

#[cfg(unix)]
mod unix {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;

    use libc::{c_int, c_void, siginfo_t};

    const SIGNALS: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT];

    struct Old([libc::sigaction; SIGNALS.len()]);

    unsafe impl Sync for Old {}
    unsafe impl Send for Old {}

    static PATH: OnceLock<CString> = OnceLock::new();
    static OLD: OnceLock<Old> = OnceLock::new();

    pub fn catch(path: &Path) {
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else { return };
        if PATH.set(path).is_err() {
            return;
        }
        unsafe {
            let mut old: [libc::sigaction; SIGNALS.len()] = std::mem::zeroed();
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = on_signal as *const () as usize;
            new.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut new.sa_mask);
            for (i, &signal) in SIGNALS.iter().enumerate() {
                libc::sigaction(signal, &new, &mut old[i]);
            }
            let _ = OLD.set(Old(old));
        }
    }

    fn name(signal: c_int) -> &'static [u8] {
        match signal {
            libc::SIGSEGV => b"SIGSEGV",
            libc::SIGBUS => b"SIGBUS",
            libc::SIGILL => b"SIGILL",
            libc::SIGFPE => b"SIGFPE",
            libc::SIGABRT => b"SIGABRT",
            _ => b"signal",
        }
    }

    unsafe fn write_all(fd: c_int, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
            if n <= 0 {
                return;
            }
            bytes = &bytes[n as usize..];
        }
    }

    unsafe fn write_hex(fd: c_int, mut n: usize) {
        let mut buf = [0u8; 18];
        let mut i = buf.len();
        loop {
            i -= 1;
            buf[i] = b"0123456789abcdef"[n & 15];
            n >>= 4;
            if n == 0 {
                break;
            }
        }
        i -= 2;
        buf[i] = b'0';
        buf[i + 1] = b'x';
        unsafe { write_all(fd, &buf[i..]) };
    }

    unsafe fn write_place(fd: c_int, pc: usize) {
        let mut found: libc::Dl_info = unsafe { std::mem::zeroed() };
        if unsafe { libc::dladdr(pc as *const c_void, &mut found) } == 0 || found.dli_fname.is_null() {
            unsafe { write_hex(fd, pc) };
            return;
        }
        let path = unsafe { std::ffi::CStr::from_ptr(found.dli_fname) }.to_bytes();
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
        unsafe {
            write_all(fd, name);
            write_all(fd, b"+");
            write_hex(fd, pc.wrapping_sub(found.dli_fbase as usize));
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn stack() -> Option<(usize, usize)> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn stack() -> Option<(usize, usize)> {
        unsafe {
            let mut attr: libc::pthread_attr_t = std::mem::zeroed();
            if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
                return None;
            }
            let (mut low, mut size) = (std::ptr::null_mut(), 0);
            let got = libc::pthread_attr_getstack(&attr, &mut low, &mut size);
            libc::pthread_attr_destroy(&mut attr);
            (got == 0).then_some((low as usize, low as usize + size))
        }
    }

    fn overflowed(at: usize) -> bool {
        stack().is_some_and(|(low, _)| at < low + 64 * 1024 && at + 64 * 1024 > low)
    }

    const UNWOUND: usize = 64;

    struct Unwound {
        pcs: [usize; UNWOUND],
        len: usize,
    }

    unsafe extern "C" {
        fn _Unwind_Backtrace(
            trace: extern "C" fn(*mut c_void, *mut c_void) -> c_int,
            arg: *mut c_void,
        ) -> c_int;
        fn _Unwind_GetIP(context: *mut c_void) -> usize;
    }

    extern "C" fn each_frame(context: *mut c_void, arg: *mut c_void) -> c_int {
        let unwound = unsafe { &mut *arg.cast::<Unwound>() };
        let pc = unsafe { _Unwind_GetIP(context) };
        if pc == 0 || unwound.len == UNWOUND {
            return 5;
        }
        unwound.pcs[unwound.len] = pc;
        unwound.len += 1;
        0
    }

    const FRAMES: usize = 32;

    #[cfg(all(target_arch = "aarch64", any(target_os = "linux", target_os = "android")))]
    unsafe fn registers(context: *mut c_void) -> Option<(usize, usize, usize)> {
        const REGS: usize = 176 + 8;
        if context.is_null() {
            return None;
        }
        let at = |offset: usize| unsafe { *(context.cast::<u8>().add(offset) as *const usize) };
        Some((at(REGS + 32 * 8), at(REGS + 30 * 8), at(REGS + 29 * 8)))
    }

    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    unsafe fn registers(context: *mut c_void) -> Option<(usize, usize, usize)> {
        let context = unsafe { (context as *const libc::ucontext_t).as_ref() }?;
        let g = &context.uc_mcontext.gregs;
        Some((g[libc::REG_RIP as usize] as usize, 0, g[libc::REG_RBP as usize] as usize))
    }

    #[cfg(not(any(
        all(target_arch = "aarch64", any(target_os = "linux", target_os = "android")),
        all(target_arch = "x86_64", target_os = "linux")
    )))]
    unsafe fn registers(_: *mut c_void) -> Option<(usize, usize, usize)> {
        None
    }

    unsafe fn frames(context: *mut c_void) -> [usize; FRAMES] {
        let mut out = [0; FRAMES];
        let Some((pc, lr, mut fp)) = (unsafe { registers(context) }) else { return out };
        let (low, high) = stack().unwrap_or((0, 0));
        out[0] = pc;
        let mut n = 1;
        if lr != 0 {
            out[1] = lr;
            n = 2;
        }
        while n < FRAMES && fp >= low && fp + 16 <= high && fp % 8 == 0 {
            let next = unsafe { *(fp as *const usize) };
            let ret = unsafe { *((fp + 8) as *const usize) };
            if ret == 0 {
                break;
            }
            if out[n - 1] != ret {
                out[n] = ret;
                n += 1;
            }
            if next <= fp {
                break;
            }
            fp = next;
        }
        out
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe fn thread_name(buf: &mut [u8; 17]) -> &[u8] {
        if unsafe { libc::prctl(libc::PR_GET_NAME, buf.as_mut_ptr()) } != 0 {
            return &[];
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(16);
        &buf[..end]
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    unsafe fn thread_name(buf: &mut [u8; 17]) -> &[u8] {
        if unsafe { libc::pthread_getname_np(libc::pthread_self(), buf.as_mut_ptr().cast(), 16) } != 0 {
            return &[];
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(16);
        &buf[..end]
    }

    extern "C" fn on_signal(signal: c_int, info: *mut siginfo_t, context: *mut c_void) {
        unsafe {
            if let Some(path) = PATH.get() {
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, 0o644);
                if fd >= 0 {
                    write_all(fd, b"PlayLibre stopped (");
                    write_all(fd, name(signal));
                    write_all(fd, b")");
                    let mut buf = [0u8; 17];
                    let thread = thread_name(&mut buf);
                    if !thread.is_empty() {
                        write_all(fd, b" in thread ");
                        write_all(fd, thread);
                    }
                    write_all(fd, b"\n\nversion ");
                    write_all(fd, crate::update::VERSION.as_bytes());
                    write_all(fd, b"\n");
                    if !info.is_null() && signal != libc::SIGABRT {
                        let at = (*info).si_addr() as usize;
                        write_all(fd, b"address ");
                        write_hex(fd, at);
                        if overflowed(at) {
                            write_all(fd, b" (stack overflow)");
                        }
                        write_all(fd, b"\n");
                    }
                    #[cfg(feature = "app")]
                    {
                        let mut buf = [0u8; 1024];
                        let pipeline = bevy::render::render_resource::compiling(&mut buf);
                        if !pipeline.is_empty() {
                            write_all(fd, b"pipeline ");
                            write_all(fd, pipeline);
                            write_all(fd, b"\n");
                        }
                    }
                    for (i, pc) in frames(context).iter().enumerate().take_while(|(_, pc)| **pc != 0) {
                        write_all(fd, &[b'#', b'0' + (i / 10) as u8, b'0' + (i % 10) as u8, b' ']);
                        write_place(fd, *pc);
                        write_all(fd, b"\n");
                    }
                    let mut unwound = Unwound { pcs: [0; UNWOUND], len: 0 };
                    _Unwind_Backtrace(each_frame, (&raw mut unwound).cast());
                    write_all(fd, b"\n");
                    for (i, pc) in unwound.pcs[..unwound.len].iter().enumerate() {
                        write_all(fd, &[b'u', b'0' + (i / 10) as u8, b'0' + (i % 10) as u8, b' ']);
                        write_place(fd, *pc);
                        write_all(fd, b"\n");
                    }
                    libc::close(fd);
                }
            }
            let i = SIGNALS.iter().position(|&s| s == signal);
            match (OLD.get(), i) {
                (Some(old), Some(i)) => libc::sigaction(signal, &old.0[i], std::ptr::null_mut()),
                _ => libc::signal(signal, libc::SIG_DFL) as c_int,
            };
            if signal == libc::SIGABRT || info.is_null() || (*info).si_code <= 0 {
                libc::raise(signal);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    #[repr(C)]
    struct Record {
        code: u32,
    }

    #[repr(C)]
    struct Pointers {
        record: *const Record,
        _context: *const c_void,
    }

    type Filter = unsafe extern "system" fn(*const Pointers) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>;
    }

    static PATH: OnceLock<PathBuf> = OnceLock::new();

    pub fn catch(path: &Path) {
        if PATH.set(path.to_owned()).is_ok() {
            unsafe {
                SetUnhandledExceptionFilter(Some(filter));
            }
        }
    }

    fn name(code: u32) -> String {
        match code {
            0xC000_0005 => "access violation".into(),
            0xC000_00FD => "stack overflow".into(),
            0xC000_001D => "illegal instruction".into(),
            0xC000_0094 => "divide by zero".into(),
            0xC000_0409 => "stack buffer overrun".into(),
            0x8000_0003 => "breakpoint".into(),
            _ => format!("0x{code:08X}"),
        }
    }

    unsafe extern "system" fn filter(pointers: *const Pointers) -> i32 {
        let code = unsafe { pointers.as_ref().and_then(|p| p.record.as_ref()).map_or(0, |r| r.code) };
        if let Some(path) = PATH.get()
            && !path.exists()
        {
            let thread = std::thread::current();
            let mut text = format!("PlayLibre stopped ({})", name(code));
            if let Some(name) = thread.name() {
                text.push_str(&format!(" in thread {name}"));
            }
            let _ = std::fs::write(path, text + "\n");
        }
        0
    }
}
