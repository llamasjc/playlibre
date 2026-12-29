use std::sync::OnceLock;

struct Cores {
    count: usize,
    all: usize,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fast: Vec<usize>,
}

fn cores() -> &'static Cores {
    static CORES: OnceLock<Cores> = OnceLock::new();
    CORES.get_or_init(|| {
        let all = std::thread::available_parallelism().map_or(2, |n| n.get());
        let fast = find_fast();
        let count = if fast.is_empty() { all } else { fast.len().min(all) };
        Cores {
            count: count.max(1),
            all: all.max(1),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            fast,
        }
    })
}

pub fn fast_count() -> usize {
    cores().count
}

pub fn all_count() -> usize {
    cores().all
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn find_fast() -> Vec<usize> {
    let read = |cpu: usize, file: &str| -> Option<u64> {
        std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/{file}")).ok()?.trim().parse().ok()
    };
    let Ok(online) = std::fs::read_to_string("/sys/devices/system/cpu/online") else { return Vec::new() };
    let cpus = parse_list(online.trim());
    for (file, keep) in [("cpu_capacity", 0.5), ("cpufreq/cpuinfo_max_freq", 0.8)] {
        let scores: Option<Vec<u64>> = cpus.iter().map(|&c| read(c, file)).collect();
        let Some(scores) = scores else { continue };
        let top = scores.iter().copied().max().unwrap_or(0);
        if top == 0 {
            continue;
        }
        let fast: Vec<usize> = cpus
            .iter()
            .zip(&scores)
            .filter(|(_, s)| **s as f64 >= top as f64 * keep)
            .map(|(c, _)| *c)
            .collect();
        return if fast.len() == cpus.len() { Vec::new() } else { fast };
    }
    Vec::new()
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_list(list: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in list.split(',') {
        let mut ends = part.split('-').filter_map(|n| n.trim().parse::<usize>().ok());
        if let Some(a) = ends.next() {
            out.extend(a..=ends.next().unwrap_or(a));
        }
    }
    out
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
fn find_fast() -> Vec<usize> {
    let mut n: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: a nul-terminated name and an int-sized buffer.
    let ok = unsafe {
        libc::sysctlbyname(
            c"hw.perflevel0.logicalcpu".as_ptr(),
            (&raw mut n).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } == 0;
    if ok && n > 0 { (0..n as usize).collect() } else { Vec::new() }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios")))]
fn find_fast() -> Vec<usize> {
    Vec::new()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[allow(unsafe_code)]
pub fn stay_fast() {
    let fast = &cores().fast;
    if fast.is_empty() {
        return;
    }
    // SAFETY: a zeroed cpu_set_t is empty; the set is only read by the call.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for &c in fast {
            libc::CPU_SET(c, &mut set);
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
pub fn stay_fast() {
    // SAFETY: only changes the calling thread's class.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios")))]
pub fn stay_fast() {}

#[cfg(target_os = "android")]
static BUSY: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

/// For threads that every frame waits for.
pub fn busy() {
    stay_fast();
    #[cfg(target_os = "android")]
    BUSY.lock().unwrap_or_else(|e| e.into_inner()).push(tid());
}

#[cfg(target_os = "android")]
pub fn busy_tids(out: &mut Vec<i32>) {
    out.extend_from_slice(&BUSY.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Lets the threads that draw and step the game go before this one.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn stay_back() {
    // SAFETY: on Linux this only changes the calling thread.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn stay_back() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> isize;
        fn SetThreadPriority(thread: isize, priority: i32) -> i32;
    }
    const BELOW_NORMAL: i32 = -1;
    // SAFETY: the handle always stands for the calling thread.
    unsafe {
        SetThreadPriority(GetCurrentThread(), BELOW_NORMAL);
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn stay_back() {}

/// Lets waits end on the millisecond.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn exact_waits() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeBeginPeriod(milliseconds: u32) -> u32;
    }
    // SAFETY: takes a plain number.
    unsafe {
        timeBeginPeriod(1);
    }
}

#[cfg(not(windows))]
pub fn exact_waits() {}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub fn tid() -> i32 {
    // SAFETY: no arguments.
    unsafe { libc::gettid() }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(unsafe_code)]
    fn only_the_thread_that_asks_stays_back() {
        // SAFETY: only reads the calling thread's priority.
        let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let before = nice();
        std::thread::spawn(move || {
            super::stay_back();
            assert!(nice() >= 10);
        })
        .join()
        .unwrap();
        assert_eq!(nice(), before);
    }

    #[test]
    fn lists() {
        assert_eq!(super::parse_list("0-3,6,8-9"), vec![0, 1, 2, 3, 6, 8, 9]);
        assert_eq!(super::parse_list("0"), vec![0]);
        assert!(super::fast_count() >= 1);
    }
}
