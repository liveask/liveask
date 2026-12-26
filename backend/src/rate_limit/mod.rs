mod redis;

pub use crate::rate_limit::redis::RedisRateLimiter;

use async_trait::async_trait;

#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait RateLimiter: Send + Sync {
    /// Counts a hit for `key`; true while there were at most `limit` within the window.
    async fn allow(&self, key: &str, limit: i64, window_secs: usize) -> bool;
}
