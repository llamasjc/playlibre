//! What requests that can't be done are answered with.

use axum::http::StatusCode;

/// How far a signed time may be from the Hub's.
const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;

pub(crate) type Failure = (StatusCode, String);

/// The Hub itself went wrong, mostly its database.
pub(crate) fn internal(e: impl std::fmt::Display) -> Failure {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

pub(crate) fn bad(why: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, why.into())
}

/// Refuses requests signed long ago, or with a clock set wrong.
pub(crate) fn on_time(time: i64) -> Result<(), Failure> {
    if (time - crate::social::now_ms()).abs() > CLOCK_SLACK_MS {
        return Err(bad("this computer's clock is too far off"));
    }
    Ok(())
}
