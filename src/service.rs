use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opencode_kit::async_task::block_on_fast;
use opencode_kit::client::Server;
use opencode_kit::local_service;
use opencode_kit::servers::probe::ServerInfo;
use opencode_kit::wire_error::WireKind;
use serde::{Deserialize, Serialize};

use crate::config::Config;

const STATE_FILE: &str = "opencode.toml";
const LISTEN_HOST: &str = "0.0.0.0";
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);
const STARTING_WAIT: Duration = Duration::from_secs(5);
const RETURN_GRACE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);

#[derive(Debug, Deserialize, Serialize)]
struct LocalServer {
    url: String,
    password: String,
    #[serde(default)]
    hostname: String,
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
    let dir = crate::paths::state_dir().ok_or("no state directory")?;
    local(&dir, &cfg.opencode, managed, true).0
}

pub fn owns_choice(cfg: &Config, paired: bool) -> bool {
    cfg.server.is_none() && !paired
}

pub struct Recovery {
    pub result: Result<Option<Server>, String>,
    pub started: bool,
}

pub fn recover(cfg: &Config, current: &Server, may_start: bool) -> Recovery {
    match crate::paths::state_dir() {
        Some(dir) => recover_in(&dir, &cfg.opencode, current, managed, may_start, RETURN_GRACE),
        None => Recovery { result: Err("no state directory".into()), started: false },
    }
}

fn recover_in(
    dir: &Path,
    bin: &str,
    current: &Server,
    managed: impl Fn() -> Option<Server>,
    may_start: bool,
    grace: Duration,
) -> Recovery {
    let deadline = Instant::now() + grace;
    loop {
        if present(current) {
            return Recovery { result: Ok(None), started: false };
        }
        if let Some(server) = managed() {
            return Recovery { result: Ok(Some(server)), started: false };
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL);
    }
    let (result, started) = local(dir, bin, managed, may_start);
    Recovery { result: result.map(Some), started }
}

fn local(dir: &Path, bin: &str, managed: impl Fn() -> Option<Server>, may_start: bool) -> (Result<Server, String>, bool) {
    let _lock = match lock(dir) {
        Ok(file) => file,
        Err(e) => return (Err(format!("couldn't lock {}: {e}", dir.display())), false),
    };
    if let Some(server) = managed().or_else(|| existing(dir)) {
        return (Ok(server), false);
    }
    if !may_start {
        return (Err("The opencode server keeps stopping. Restart cubby to try again.".into()), false);
    }
    (start(dir, bin), true)
}

fn lock(dir: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("opencode.lock"))?;
    file.lock()?;
    Ok(file)
}

fn start(dir: &Path, bin: &str) -> Result<Server, String> {
    let (local, mut child) = spawn(bin, dir)?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(server) = probe(&local) {
            if let Err(e) = save_at(&dir.join(STATE_FILE), &local) {
                eprintln!("cubby: couldn't record the opencode server: {e}");
            }
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(server);
        }
        std::thread::sleep(POLL);
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("`{bin} serve` did not answer within {}s", BOOT_TIMEOUT.as_secs()))
}

fn load(path: &Path) -> Option<LocalServer> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn save_at(path: &Path, local: &LocalServer) -> Result<(), String> {
    let body = toml::to_string_pretty(local).map_err(|e| e.to_string())?;
    crate::paths::write_private(path, &body).map_err(|e| e.to_string())
}

fn probe(local: &LocalServer) -> Option<Server> {
    let server = Server::anonymous(&local.url).with_password(&local.password);
    answers(&server).then_some(server)
}

fn local_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_owned() };
    for (wildcard, loopback) in [("0.0.0.0", "127.0.0.1"), ("[::]", "[::1]")] {
        if let Some(after) = rest.strip_prefix(wildcard).filter(|a| a.is_empty() || a.starts_with(':') || a.starts_with('/')) {
            return format!("{scheme}://{loopback}{after}");
        }
    }
    url.to_owned()
}

fn answers(server: &Server) -> bool {
    let deadline = Instant::now() + STARTING_WAIT;
    while server.reachable() {
        match block_on_fast(server.get("/api/info")) {
            Ok(info) => return ServerInfo::from_json(crate::ui::data(&info)).is_some(),
            Err(e) if e.status() == Some(503) && Instant::now() < deadline => std::thread::sleep(POLL),
            Err(_) => return false,
        }
    }
    false
}

fn present(server: &Server) -> bool {
    server.reachable()
        && match block_on_fast(server.get("/api/info")) {
            Ok(_) => true,
            Err(e) => !matches!(e.status(), Some(401 | 403 | 404)) && !matches!(e.kind, WireKind::NotOpenCode { .. }),
        }
}

fn managed() -> Option<Server> {
    let service = local_service::read_local_service()?;
    let server = Server::anonymous(&service.base);
    let server = match &service.password {
        Some(password) => server.with_password(password),
        None => server,
    };
    answers(&server).then_some(server)
}

fn existing(dir: &Path) -> Option<Server> {
    let local = load(&dir.join(STATE_FILE))?;
    (local.hostname == LISTEN_HOST).then(|| probe(&local)).flatten()
}

fn parse_startup(line: &str, url: &mut Option<String>, password: &mut Option<String>) {
    if let Some(rest) = line.strip_prefix("server listening on ") {
        *url = Some(local_url(rest.trim()));
    } else if let Some(rest) = line.strip_prefix("server password ") {
        *password = Some(rest.trim().to_owned());
    }
}

fn spawn(bin: &str, dir: &Path) -> Result<(LocalServer, Child), String> {
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--hostname", LISTEN_HOST, "--port", "0"])
        .current_dir(dir)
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
    Ok((LocalServer { url, password, hostname: LISTEN_HOST.to_owned() }, child))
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
    fn wildcard_listen_urls_become_local_loopback_urls() {
        let mut url = None;
        let mut password = None;
        parse_startup("server listening on http://0.0.0.0:57217", &mut url, &mut password);
        assert_eq!(url.as_deref(), Some("http://127.0.0.1:57217"));
        parse_startup("server listening on http://[::]:57218", &mut url, &mut password);
        assert_eq!(url.as_deref(), Some("http://[::1]:57218"));
    }

    #[test]
    fn local_server_state_round_trips() {
        let dir = std::env::temp_dir().join(format!("cubby-service-test-{}", std::process::id()));
        let path = dir.join("opencode.toml");
        let local = LocalServer { url: "http://127.0.0.1:4096".into(), password: "pw".into(), hostname: LISTEN_HOST.into() };
        save_at(&path, &local).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.url, local.url);
        assert_eq!(loaded.password, local.password);
        assert_eq!(loaded.hostname, LISTEN_HOST);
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

    struct Fixture {
        dir: std::path::PathBuf,
        bin: String,
        url: String,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("cubby-service-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let url = serve("200 OK", r#"{"version":"2.6.7","pid":1}"#);
            let bin = dir.join("opencode");
            let script = format!(
                "#!/bin/sh\npwd >> starts\nprintf '%s\\n' \"$@\" >> args\nsleep 0.2\necho 'server listening on {url}'\necho 'server password pw'\n"
            );
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { bin: bin.display().to_string(), dir, url }
        }

        fn starts(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.join("starts")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn args(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.join("args")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn record(&self, url: &str) {
            save_at(&self.dir.join(STATE_FILE), &LocalServer { url: url.into(), password: "pw".into(), hostname: LISTEN_HOST.into() }).unwrap();
        }

        fn record_legacy(&self, url: &str) {
            let body = format!("url = \"{url}\"\npassword = \"pw\"\n");
            std::fs::write(self.dir.join(STATE_FILE), body).unwrap();
        }
    }

    fn serve(status: &'static str, body: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0; 4096];
                if stream.read(&mut buf).unwrap_or(0) == 0 {
                    continue;
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        url
    }

    fn gone() -> Server {
        Server::anonymous("http://127.0.0.1:1")
    }

    #[test]
    fn managed_service_is_preferred_to_a_recorded_server() {
        let f = Fixture::new("managed");
        f.record(&f.url);
        let url = serve("200 OK", r#"{"version":"2.6.7","pid":2}"#);
        let (server, started) = local(&f.dir, &f.bin, || Some(Server::anonymous(&url)), true);
        assert_eq!(server.unwrap().base, url);
        assert!(!started);
        assert!(f.starts().is_empty());
    }

    #[test]
    fn stale_record_is_replaced_and_then_reused() {
        let f = Fixture::new("stale");
        f.record("http://127.0.0.1:1");
        let (server, started) = local(&f.dir, &f.bin, || None, true);
        assert_eq!(server.unwrap().base, f.url);
        assert!(started);
        assert_eq!(f.args(), ["serve", "--hostname", "0.0.0.0", "--port", "0"]);
        let (server, started) = local(&f.dir, &f.bin, || None, true);
        assert_eq!(server.unwrap().base, f.url);
        assert!(!started);
        assert_eq!(f.starts(), [f.dir.canonicalize().unwrap().display().to_string()]);
    }

    #[test]
    fn legacy_loopback_record_is_replaced() {
        let f = Fixture::new("legacy");
        f.record_legacy(&f.url);
        let (server, started) = local(&f.dir, &f.bin, || None, true);
        assert_eq!(server.unwrap().base, f.url);
        assert!(started);
    }

    #[test]
    fn simultaneous_launches_start_one_server() {
        let f = Fixture::new("race");
        std::thread::scope(|scope| {
            let runs: Vec<_> = (0..4).map(|_| scope.spawn(|| local(&f.dir, &f.bin, || None, true).0.unwrap().base)).collect();
            for run in runs {
                assert_eq!(run.join().unwrap(), f.url);
            }
        });
        assert_eq!(f.starts().len(), 1);
    }

    #[test]
    fn recovery_keeps_a_server_that_is_still_there() {
        let f = Fixture::new("alive");
        for status in ["200 OK", "503 Service Unavailable"] {
            let current = Server::anonymous(&serve(status, r#"{"version":"2.6.7"}"#));
            let recovery = recover_in(&f.dir, &f.bin, &current, || None, true, Duration::ZERO);
            assert!(matches!(recovery.result, Ok(None)));
        }
        assert!(f.starts().is_empty());
    }

    #[test]
    fn recovery_waits_for_the_managed_service_before_starting_one() {
        let f = Fixture::new("returning");
        let back = Instant::now() + Duration::from_millis(400);
        let managed = || (Instant::now() >= back).then(|| Server::anonymous("http://127.0.0.1:2"));
        let recovery = recover_in(&f.dir, &f.bin, &gone(), managed, true, Duration::from_secs(10));
        assert_eq!(recovery.result.unwrap().unwrap().base, "http://127.0.0.1:2");
        assert!(f.starts().is_empty());
    }

    #[test]
    fn recovery_starts_a_server_only_when_allowed() {
        let f = Fixture::new("limit");
        let recovery = recover_in(&f.dir, &f.bin, &gone(), || None, false, Duration::ZERO);
        assert!(recovery.result.is_err());
        assert!(f.starts().is_empty());
        let recovery = recover_in(&f.dir, &f.bin, &gone(), || None, true, Duration::ZERO);
        assert!(recovery.started);
        assert_eq!(recovery.result.unwrap().unwrap().base, f.url);
    }

    #[test]
    fn other_programs_on_a_registered_port_are_rejected() {
        assert!(!answers(&Server::anonymous(&serve("401 Unauthorized", "{}"))));
        assert!(!answers(&Server::anonymous(&serve("200 OK", "{}"))));
        assert!(!answers(&gone()));
    }
}
