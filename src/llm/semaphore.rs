//! 按需创建全局信号量，供并发调用方共享同一个并发额度。

use std::sync::OnceLock;

use tokio::sync::Semaphore;

static SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

pub fn get_semphore() -> &'static Semaphore {
    SEMAPHORE.get_or_init(|| Semaphore::new(3))
}
