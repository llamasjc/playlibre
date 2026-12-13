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

    extern "C" fn on_signal(signal: c_int, info: *mut siginfo_t, _: *mut c_void) {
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
                    write_all(fd, b"\n");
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
