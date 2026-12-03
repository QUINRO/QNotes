//! Identifier and clock helpers.

use std::time::{SystemTime, UNIX_EPOCH};

/// `prefix_` plus 32 hex characters from a random UUID.
pub fn id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

/// Milliseconds since the Unix epoch.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}
