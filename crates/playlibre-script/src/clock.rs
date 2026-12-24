#[cfg(not(target_arch = "wasm32"))]
pub(crate) use web_time::Instant;

#[cfg(target_arch = "wasm32")]
pub(crate) use page::Instant;

#[cfg(target_arch = "wasm32")]
mod page {
    use std::time::Duration;

    use wasm_bindgen::prelude::wasm_bindgen;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = performance, js_name = now)]
        fn now_ms() -> f64;
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(crate) struct Instant(f64);

    impl Instant {
        pub(crate) fn now() -> Self {
            Self(now_ms())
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
