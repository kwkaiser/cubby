use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use opencode_kit::client::{DEFAULT_SERVER, Server};
use opencode_kit::local_service;

use crate::config::Config;

const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

pub fn ensure(cfg: &Config, paired: Option<&crate::remote::Paired>) -> Result<Server, String> {
    if cfg.server.is_none()
        && let Some(p) = paired
    {
        let server = crate::remote::server_for(p);
        return if server.reachable() { Ok(server) } else { Err(format!("{} ({}) is not reachable", p.name, p.url)) };
    }
    if let Some(url) = &cfg.server {
        let server = match &cfg.password {
            Some(p) => Server::new(url).with_password(p),
            None => Server::new(url),
        };
        return if server.reachable() { Ok(server) } else { Err(format!("{url} is not reachable")) };
    }
    if let Some(server) = registered() {
        return Ok(server);
    }
    spawn(&cfg.opencode)?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(server) = registered() {
            return Ok(server);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(format!("`{} serve --service` did not come up within {}s", cfg.opencode, BOOT_TIMEOUT.as_secs()))
}

fn registered() -> Option<Server> {
    local_service::registered(&Server::new(DEFAULT_SERVER)).filter(Server::reachable)
}

fn spawn(bin: &str) -> Result<(), String> {
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--service"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map(drop).map_err(|e| format!("couldn't start `{bin} serve --service`: {e}"))
}
