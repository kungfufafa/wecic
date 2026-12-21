use laravel::config::filesystems::{Filesystems, LocalDisk, ReadThroughDisk};
use laravel::config::{self, Env};

pub(crate) const SHARED_PRIVATE_DISK: &str = "portal-shared-private";

pub(crate) fn shared_private_root(env: &Env) -> Option<String> {
    env.get::<String>("PORTAL_SHARED_PRIVATE_ROOT")
        .filter(|root| !root.trim().is_empty())
}

#[config::section]
fn filesystems(env: &Env) -> Filesystems {
    let mut filesystems = Filesystems::from_env(env);
    if let Some(root) = shared_private_root(env) {
        filesystems.add_disk("php-private", LocalDisk::new(root));
        filesystems.add_disk(
            SHARED_PRIVATE_DISK,
            ReadThroughDisk::new("php-private", "local").without_promotion(),
        );
    }
    filesystems
}
