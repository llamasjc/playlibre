#[cfg(not(target_arch = "wasm32"))]
pub(crate) use web_time::Instant;

#[cfg(target_arch = "wasm32")]
pub(crate) use page::Instant;
#[cfg(target_arch = "wasm32")]
pub use page::page_time;

#[cfg(target_arch = "wasm32")]
mod page {
    use std::time::Duration;

    use wasm_bindgen::prelude::wasm_bindgen;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn now_ms() -> f64;
    }

    #[cfg(target_feature = "atomics")]
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = performance, js_name = timeOrigin, thread_local_v2)]
        static ORIGIN: f64;
    }

    // Each thread's clock starts when it does. This is when that was, by the
    // main thread's.
    #[cfg(target_feature = "atomics")]
    thread_local! {
        static BEGAN: f64 = {
            static MAIN: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
            let own = ORIGIN.with(|o| *o);
            own - *MAIN.get_or_init(|| own)
        };
    }

    /// Milliseconds since the page opened.
    #[cfg(target_feature = "atomics")]
    pub fn page_time() -> f64 {
        now_ms() + BEGAN.with(|b| *b)
    }

    #[cfg(not(target_feature = "atomics"))]
    pub fn page_time() -> f64 {
        now_ms()
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) struct Instant(f64);

    impl Instant {
        pub(crate) fn now() -> Self {
            Self(page_time())
        }

        pub(crate) fn duration_since(&self, earlier: Self) -> Duration {
            Duration::from_nanos(((self.0 - earlier.0) * 1e6) as u64)
        }

        pub(crate) fn saturating_duration_since(&self, earlier: Self) -> Duration {
            self.duration_since(earlier)
        }

        pub(crate) fn elapsed(&self) -> Duration {
            Self::now().duration_since(*self)
        }
    }

    impl std::ops::Add<Duration> for Instant {
        type Output = Self;
        fn add(self, d: Duration) -> Self {
            Self(self.0 + d.as_nanos() as f64 / 1e6)
        }
    }

    impl std::ops::AddAssign<Duration> for Instant {
        fn add_assign(&mut self, d: Duration) {
            *self = *self + d;
        }
    }

    impl std::ops::Sub for Instant {
        type Output = Duration;
        fn sub(self, earlier: Self) -> Duration {
            self.duration_since(earlier)
        }
    }

    impl Ord for Instant {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.0.total_cmp(&other.0)
        }
    }

    impl PartialOrd for Instant {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Eq for Instant {}
}
