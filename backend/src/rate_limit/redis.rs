use super::RateLimiter;
use crate::error::Result;
use async_trait::async_trait;

pub struct RedisRateLimiter {
    redis: deadpool_redis::Pool,
}

impl RedisRateLimiter {
    pub const fn new(pool: deadpool_redis::Pool) -> Self {
        Self { redis: pool }
    }

    async fn hit(&self, key: &str, window_secs: usize) -> Result<i64> {
        let mut db = self.redis.get().await?;

        // SET NX starts the window, so later hits don't extend it
        let (count,) = redis::pipe()
            .atomic()
            .cmd("SET")
            .arg(key)
            .arg(0_i64)
            .arg("EX")
            .arg(window_secs)
            .arg("NX")
            .ignore()
            .incr(key, 1_i64)
            .query_async::<_, (i64,)>(&mut db)
            .await?;

        Ok(count)
    }
}

#[async_trait]
impl RateLimiter for RedisRateLimiter {
    async fn allow(&self, key: &str, limit: i64, window_secs: usize) -> bool {
        match self.hit(&format!("ratelimit/{key}"), window_secs).await {
            Ok(count) => count <= limit,
            // fail closed: without the limit this could be used to spam people
            Err(e) => {
                tracing::error!("rate limit error: {e}");
                false
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[tokio::test]
    async fn fails_closed_without_redis() {
        let pool = crate::redis_pool::create_pool("redis://127.0.0.1:1").unwrap();
        assert!(!RedisRateLimiter::new(pool).allow("key", 10, 60).await);
    }
}
