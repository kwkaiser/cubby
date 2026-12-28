use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opencode_kit::client::Server;
use serde::{Deserialize, Serialize};

use crate::config::Config;

const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize, Serialize)]
struct LocalServer {
    url: String,
    password: String,
}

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
    if let Some(server) = existing() {
        return Ok(server);
    }
    let (local, mut child) = spawn(&cfg.opencode)?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(server) = probe(&local) {
            let _ = save(&local);
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(server);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("`{} serve` did not answer within {}s", cfg.opencode, BOOT_TIMEOUT.as_secs()))
}

fn state_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state")))?;
    Some(base.join("cubby").join("opencode.toml"))
}

fn load(path: &Path) -> Option<LocalServer> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn save(local: &LocalServer) -> Result<(), String> {
    let path = state_path().ok_or("no state directory")?;
    save_at(&path, local)
}

fn save_at(path: &Path, local: &LocalServer) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let body = toml::to_string_pretty(local).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn probe(local: &LocalServer) -> Option<Server> {
    let server = Server::anonymous(&local.url).with_password(&local.password);
    if !server.reachable() {
        return None;
    }
    let ok = opencode_kit::async_task::block_on_fast(server.get("/api/info")).is_ok();
    ok.then_some(server)
}

fn existing() -> Option<Server> {
    let local = load(&state_path()?)?;
    probe(&local)
}

fn parse_startup(line: &str, url: &mut Option<String>, password: &mut Option<String>) {
    if let Some(rest) = line.strip_prefix("server listening on ") {
        *url = Some(rest.trim().to_owned());
    } else if let Some(rest) = line.strip_prefix("server password ") {
        *password = Some(rest.trim().to_owned());
    }
}

fn spawn(bin: &str) -> Result<(LocalServer, Child), String> {
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .env_remove("OPENCODE_PASSWORD")
        .env_remove("OPENCODE_SERVER_PASSWORD")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start `{bin} serve`: {e}"))?;
    let stdout = child.stdout.take().ok_or_else(|| format!("couldn't read `{bin} serve` output"))?;
    let (tx, rx) = mpsc::channel();
    let name = bin.to_owned();
    std::thread::spawn(move || {
        let mut url = None;
        let mut password = None;
        let mut sent = false;
        let mut lines = BufReader::new(stdout).lines();
        while let Some(Ok(line)) = lines.next() {
            parse_startup(&line, &mut url, &mut password);
            if !sent
                && let (Some(u), Some(p)) = (&url, &password)
            {
                let _ = tx.send(Ok((u.clone(), p.clone())));
                sent = true;
            }
        }
        if !sent {
            let _ = tx.send(Err(format!("`{name} serve` exited before reporting its address")));
        }
    });
    let (url, password) = match rx.recv_timeout(BOOT_TIMEOUT) {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("`{bin} serve` did not report its address within {}s", BOOT_TIMEOUT.as_secs()));
        }
    };
    Ok((LocalServer { url, password }, child))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_startup_lines() {
        let mut url = None;
        let mut password = None;
        parse_startup("server listening on http://127.0.0.1:57217", &mut url, &mut password);
        parse_startup("server password secret", &mut url, &mut password);
        assert_eq!(url.as_deref(), Some("http://127.0.0.1:57217"));
        assert_eq!(password.as_deref(), Some("secret"));
    }

    #[test]
    fn local_server_state_round_trips() {
        let dir = std::env::temp_dir().join(format!("cubby-service-test-{}", std::process::id()));
        let path = dir.join("opencode.toml");
        let local = LocalServer { url: "http://127.0.0.1:4096".into(), password: "pw".into() };
        save_at(&path, &local).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.url, local.url);
        assert_eq!(loaded.password, local.password);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn configured_server_is_not_replaced_by_local_start() {
        let cfg = Config {
            server: Some("http://127.0.0.1:1".into()),
            opencode: "cubby-test-missing-opencode".into(),
            ..Config::default()
        };
        let err = ensure(&cfg, None).unwrap_err();
        assert!(err.contains("http://127.0.0.1:1"));
    }
}
