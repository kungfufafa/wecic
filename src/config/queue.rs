use laravel::config::queue::{FailedJobs, Queue};
use laravel::config::{self, Env};

#[config::section]
fn queue(env: &Env) -> Queue {
    let mut queue = Queue::from_env(env);
    if env.get::<String>("DB_QUEUE_FAILED_TABLE").is_none()
        && let FailedJobs::Database(failed) = &mut queue.failed
    {
        failed.table = "rust_failed_jobs".into();
    }
    queue
}
