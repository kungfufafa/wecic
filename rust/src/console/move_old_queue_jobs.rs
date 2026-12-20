use std::path::{Path, PathBuf};
use std::process::Command;

use laravel::console::{Console, clap, command};

#[derive(Debug, clap::Parser)]
#[command(
    name = "portal:move-old-queue-jobs",
    about = "Move the PHP database queue to PHP Horizon's Redis queues"
)]
pub struct MoveOldQueueJobsCommand {
    /// Directory of the installed PHP application, including its Artisan entry point and .env.
    #[arg(long)]
    php_root: Option<PathBuf>,
    /// PHP CLI binary.
    #[arg(long, default_value = "php")]
    php_bin: PathBuf,
}

#[command]
impl MoveOldQueueJobsCommand {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let output = tokio::task::spawn_blocking(move || {
            let root = match self.php_root {
                Some(root) => root,
                None => {
                    let cwd = std::env::current_dir()?;
                    cwd.ancestors()
                        .find(|directory| directory.join("artisan").is_file())
                        .map(Path::to_path_buf)
                        .unwrap_or(cwd)
                }
            };
            if !root.join("artisan").is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "PHP Artisan not found; pass --php-root with the installed PHP application directory",
                ));
            }
            let mut php = Command::new(self.php_bin);
            php.current_dir(root)
                .env_clear()
                .args(["artisan", "portal:move-old-queue-jobs", "--no-interaction", "--no-ansi"]);
            for name in ["PATH", "SystemRoot"] {
                if let Some(value) = std::env::var_os(name) {
                    php.env(name, value);
                }
            }
            php.output()
        })
        .await?
        .map_err(|error| laravel::abort_with(500, format!("Could not run PHP queue migration: {error}")))?;
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            console.line(line);
        }
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            console.error(line);
        }
        Ok(output
            .status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1))
    }
}
