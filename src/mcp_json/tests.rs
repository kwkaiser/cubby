use super::config::{convert_server, load_focus_with_env};
use super::dotenv::{Env, expand, parse_dotenv};
use super::*;
use crate::testing::temp_dir;

fn env_map(pairs: &[(&str, &str)]) -> Env {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

#[test]
fn substitutes_braced_variables_and_defaults() {
    let env = env_map(&[("TOKEN", "secret"), ("EMPTY", "")]);
    assert_eq!(expand("${TOKEN}", &env), "secret");
    assert_eq!(expand("${MISSING}", &env), "");
    assert_eq!(expand("${MISSING:-fallback}", &env), "fallback");
    assert_eq!(expand("${EMPTY:-fallback}", &env), "fallback");
    assert_eq!(expand("${EMPTY-fallback}", &env), "");
    assert_eq!(expand("${MISSING-fallback}", &env), "fallback");
    assert_eq!(expand("${TOKEN:-fallback}", &env), "secret");
    assert_eq!(expand("${A:-${TOKEN}}", &env_map(&[("TOKEN", "secret")])), "secret");
    assert_eq!(expand("\\${TOKEN}", &env), "${TOKEN}");
    assert_eq!(expand("$TOKEN", &env), "$TOKEN");
}

#[test]
fn parses_dotenv_quotes_comments_and_references() {
    let mut env = env_map(&[("BASE", "root")]);
    let entries = parse_dotenv(
        "export A=one\nB=\"two words\" # ignored\nC='${A} literal'\nD=${A}-${BASE} # comment\n# comment\nEMPTY=\nE=\"line\\nbreak\"\nF='single # hash'\nG=hash#tag\nH=\"escaped \\$BASE\"\n",
        &mut env,
    );
    let map: Env = entries.into_iter().collect();
    assert_eq!(map["A"], "one");
    assert_eq!(map["B"], "two words");
    assert_eq!(map["C"], "${A} literal");
    assert_eq!(map["D"], "one-root");
    assert_eq!(map["EMPTY"], "");
    assert_eq!(map["E"], "line\nbreak");
    assert_eq!(map["F"], "single # hash");
    assert_eq!(map["G"], "hash#tag");
    assert_eq!(map["H"], "escaped $BASE");
    assert_eq!(env["A"], "one");
    assert_eq!(env["BASE"], "root");
}

#[test]
fn loads_ancestor_configs_with_env_substitution() {
    let root = temp_dir("ancestors");
    let repo = root.join("repo");
    let sub = repo.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(root.join(".env"), "PARENT_ONLY=from-parent\nSHARED=parent\n").unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"shared":{"url":"${PARENT_ONLY}"},"gone":{"url":"http://old"}}}"#,
    )
    .unwrap();
    fs::write(repo.join(".env"), "SHARED=repo\n").unwrap();
    fs::write(repo.join(".env.mcp"), "SECRET=\"s3cr3t\"\nFALLBACK=unused\n").unwrap();
    fs::write(
        repo.join(".mcp.json"),
        r#"{
            "mcpServers": {
                "shared": {
                    "type": "http",
                    "url": "${SHARED_URL:-http://127.0.0.1:8080/api/mcp}",
                    "headers": {"Authorization": "Bearer ${SECRET}", "X-Fallback": "${MISSING:-ok}"}
                },
                "local": {
                    "command": "tool",
                    "args": ["--token", "${SECRET}", "--shared", "${SHARED}"],
                    "env": {"TOKEN": "${SECRET}", "PARENT": "${PARENT_ONLY}", "LITERAL": "${SHARED}"}
                },
                "custom": {
                    "command": "run",
                    "cwd": "inner",
                    "args": ["${FALLBACK-fallback}"]
                }
            }
        }"#,
    )
    .unwrap();
    let base = env_map(&[]);
    let loaded = load_focus_with_env(sub.to_str().unwrap(), &base, None, None).unwrap();
    assert_eq!(loaded.local, ["custom", "gone", "local", "shared"].into_iter().map(String::from).collect());
    let configs = loaded.configs;
    assert_eq!(configs.len(), 4);
    assert_eq!(configs["gone"]["url"], "http://old");
    assert_eq!(configs["shared"]["type"], "remote");
    assert_eq!(configs["shared"]["url"], "http://127.0.0.1:8080/api/mcp");
    assert_eq!(configs["shared"]["headers"]["Authorization"], "Bearer s3cr3t");
    assert_eq!(configs["shared"]["headers"]["X-Fallback"], "ok");
    assert_eq!(configs["local"]["type"], "local");
    assert_eq!(configs["local"]["command"], json!(["tool", "--token", "s3cr3t", "--shared", "repo"]));
    assert_eq!(configs["local"]["cwd"], json!(repo.to_string_lossy()));
    assert_eq!(configs["local"]["environment"]["TOKEN"], "s3cr3t");
    assert_eq!(configs["local"]["environment"]["PARENT"], "from-parent");
    assert_eq!(configs["local"]["environment"]["LITERAL"], "repo");
    assert_eq!(configs["local"]["environment"]["SHARED"], "repo");
    assert_eq!(configs["custom"]["command"], json!(["run", "unused"]));
    assert_eq!(configs["custom"]["cwd"], json!(repo.join("inner").to_string_lossy()));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn diffs_removed_changed_and_added_servers() {
    let mut old = Configs::new();
    old.insert("same".into(), json!({"type": "remote", "url": "a"}));
    old.insert("removed".into(), json!({"type": "remote", "url": "b"}));
    old.insert("changed".into(), json!({"type": "remote", "url": "c"}));
    let mut target = Configs::new();
    target.insert("same".into(), json!({"type": "remote", "url": "a"}));
    target.insert("changed".into(), json!({"type": "remote", "url": "d"}));
    target.insert("added".into(), json!({"type": "remote", "url": "e"}));
    let ops = diff(&old, &target);
    assert_eq!(ops.len(), 3);
    assert!(matches!(&ops[0], Op::Delete(name) if name == "removed"));
    let puts: Vec<&str> = ops
        .iter()
        .filter_map(|op| match op {
            Op::Put { name, .. } => Some(name.as_str()),
            Op::Delete(_) => None,
        })
        .collect();
    assert_eq!(puts, vec!["added", "changed"]);
    assert!(diff(&target, &target).is_empty());
}

#[test]
fn encodes_path_segments_and_location_queries() {
    assert_eq!(encode_component("MCP Neovim Server"), "MCP%20Neovim%20Server");
    let path = mcp_path("a b", "/tmp/my dir");
    assert_eq!(path, "/api/experimental/mcp/a%20b?location%5Bdirectory%5D=%2Ftmp%2Fmy%20dir");
}

#[test]
fn ignores_non_matching_servers_and_errors() {
    assert!(convert_server(&json!({"type": "http"}), &Env::new(), &Env::new(), Path::new("/tmp")).is_err());
    assert!(convert_server(&json!("nope"), &Env::new(), &Env::new(), Path::new("/tmp")).is_err());
}

#[test]
fn load_directory_is_empty_without_file() {
    let root = temp_dir("empty");
    assert!(load_focus_with_env(root.to_str().unwrap(), &Env::new(), None, None).unwrap().configs.is_empty());
    fs::remove_dir_all(&root).unwrap();
}

fn read_request(stream: &mut std::net::TcpStream) -> (String, String) {
    use std::io::Read;
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut tmp).unwrap();
        if n == 0 {
            break buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let length: usize = headers
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length").then(|| value.trim().parse().ok()).flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + length {
        let n = stream.read(&mut tmp).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + length)]).to_string();
    let line = headers.lines().next().unwrap_or("").to_owned();
    (line, body)
}

#[test]
fn sync_puts_servers_for_active_directory() {
    use std::io::Write as _;
    let root = temp_dir("sync");
    fs::write(root.join(".env.mcp"), "TOKEN=s3cr3t\n").unwrap();
    fs::write(root.join(".mcp.json"), r#"{"mcpServers":{"docs":{"url":"https://example.test/${TOKEN}"}}}"#).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (line, body) = read_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = tx.send((line, body));
    });
    let mut s = crate::testing::app();
    s.mcp_json = State::default();
    s.mcp_json.disabled.insert("docs".into());
    let root_text = root.to_string_lossy().into_owned();
    s.directory = root_text.clone();
    let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
        std::ops::ControlFlow::Continue(())
    });
    let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
        std::ops::ControlFlow::Continue(())
    });
    let (_inbox_tx, inbox) = channel();
    s.conn = crate::app::link::Conn::Live(crate::app::link::Link {
        server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
        reads,
        writes,
        inbox,
    });
    s.clock = 1.0;
    poll(&mut s);
    let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert!(
        line.starts_with(&format!("PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}", encode_component(&root_text))),
        "{line}"
    );
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["config"]["type"], "remote");
    assert_eq!(body["config"]["url"], "https://example.test/s3cr3t");
    assert_eq!(body["config"]["disabled"], true);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn sync_puts_global_servers_with_overrides() {
    use std::io::Write as _;
    let root = temp_dir("global-sync");
    let config = temp_dir("global-config");
    let global = config.join("mcp.json");
    fs::write(&global, r#"{"mcpServers":{"docs":{"url":"https://example.test/global"}}}"#).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (line, body) = read_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = tx.send((line, body));
    });
    let mut s = crate::testing::app();
    s.mcp_json = State::default();
    s.mcp_json.global = Some(global);
    s.mcp_json.disabled.insert("docs".into());
    let root_text = root.to_string_lossy().into_owned();
    s.directory = root_text.clone();
    let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
        std::ops::ControlFlow::Continue(())
    });
    let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
        std::ops::ControlFlow::Continue(())
    });
    let (_inbox_tx, inbox) = channel();
    s.conn = crate::app::link::Conn::Live(crate::app::link::Link {
        server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
        reads,
        writes,
        inbox,
    });
    s.clock = 1.0;
    poll(&mut s);
    let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert!(
        line.starts_with(&format!("PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}", encode_component(&root_text))),
        "{line}"
    );
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["config"]["url"], "https://example.test/global");
    assert_eq!(body["config"]["disabled"], true);
    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&config).unwrap();
}

#[test]
fn manual_overrides_disable_matching_servers() {
    let mut configs = Configs::new();
    configs.insert("docs".into(), json!({"type": "remote", "url": "https://docs"}));
    configs.insert("local".into(), json!({"type": "local", "command": ["tool"]}));
    configs.insert("pinned".into(), json!({"type": "remote", "url": "https://pinned", "disabled": false}));
    let disabled: BTreeSet<String> = ["docs".to_owned(), "pinned".to_owned()].into_iter().collect();
    apply_overrides(&mut configs, &disabled);
    assert_eq!(configs["docs"]["disabled"], true);
    assert_eq!(configs["pinned"]["disabled"], true);
    assert!(configs["local"].get("disabled").is_none());
}

#[test]
fn override_state_round_trips() {
    let root = temp_dir("overrides");
    let path = root.join("mcp.toml");
    let mut state = State::default();
    state.disabled.insert("docs".into());
    state.disabled.insert("grafana".into());
    state.profile = Some("work".into());
    state.save_to(&path);
    let mut loaded = State::default();
    loaded.load_from(&path);
    assert_eq!(loaded.disabled, state.disabled);
    assert_eq!(loaded.profile, state.profile);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn profiles_merge_common_and_override_by_name() {
    let root = temp_dir("profiles");
    let repo = root.join("repo");
    let config = root.join("config");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&config).unwrap();
    let global = config.join("mcp.json");
    fs::write(
        &global,
        r#"{
            "mcpServers": {
                "shared": {"url": "https://shared.test"},
                "notion": {"url": "https://personal.test"}
            },
            "profiles": {
                "work": {
                    "mcpServers": {
                        "notion": {"url": "https://work.test"},
                        "slack": {"url": "https://slack.test"}
                    }
                },
                "personal": {"mcpServers": {}},
                "empty": {"mcpServers": {}}
            }
        }"#,
    )
    .unwrap();
    assert_eq!(profile_names(&global).unwrap(), vec!["work", "personal", "empty"]);
    assert!(profile_names(&config.join("missing.json")).unwrap().is_empty());
    fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"shared":{"url":"https://repo.test"}}}"#).unwrap();
    let work = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("work")).unwrap().configs;
    assert_eq!(work["shared"]["url"], "https://repo.test");
    assert_eq!(work["notion"]["url"], "https://work.test");
    assert_eq!(work["slack"]["url"], "https://slack.test");
    let personal = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("personal")).unwrap().configs;
    assert_eq!(personal["shared"]["url"], "https://repo.test");
    assert_eq!(personal["notion"]["url"], "https://personal.test");
    assert!(!personal.contains_key("slack"));
    assert!(load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), Some("missing")).is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn switching_profiles_diffs_out_old_profile_servers() {
    let root = temp_dir("profile-diff");
    let config = root.join("config");
    fs::create_dir_all(&config).unwrap();
    let global = config.join("mcp.json");
    fs::write(
        &global,
        r#"{
            "mcpServers": {"shared": {"url": "https://shared.test"}},
            "profiles": {
                "work": {"mcpServers": {"notion": {"url": "https://notion.test"}}},
                "personal": {"mcpServers": {}}
            }
        }"#,
    )
    .unwrap();
    let root_text = root.to_string_lossy().into_owned();
    let work = load_focus_with_env(&root_text, &Env::new(), Some(&global), Some("work")).unwrap().configs;
    let personal = load_focus_with_env(&root_text, &Env::new(), Some(&global), Some("personal")).unwrap().configs;
    let ops = diff(&work, &personal);
    assert_eq!(ops.len(), 1);
    assert!(matches!(&ops[0], Op::Delete(name) if name == "notion"));
    let mut state = State { profiles: vec!["work".into(), "personal".into()], ..State::default() };
    state.next_scan = 99.0;
    assert!(state.select_profile("personal", 10.0));
    assert_eq!(state.next_scan, 0.0);
    assert_eq!(state.profile_due, Some(12.0));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn active_profile_prefers_selected_then_declared_then_first() {
    let mut state = State { profiles: vec!["work".into(), "personal".into()], ..State::default() };
    assert_eq!(state.active_profile(None).as_deref(), Some("work"));
    assert_eq!(state.active_profile(Some("personal")).as_deref(), Some("personal"));
    state.profile = Some("personal".into());
    assert_eq!(state.active_profile(Some("work")).as_deref(), Some("personal"));
    state.profile = Some("missing".into());
    assert_eq!(state.active_profile(Some("work")).as_deref(), Some("work"));
    assert!(state.select_profile("personal", 0.0));
    assert!(!state.select_profile("missing", 0.0));
    assert_eq!(state.profile.as_deref(), Some("personal"));
    state.profiles.clear();
    assert_eq!(state.active_profile(Some("personal")), None);
}

#[test]
fn discovering_follows_initial_scan_and_in_flight_apply() {
    let mut state = State { live: true, ..State::default() };
    assert!(state.discovering("/tmp"));
    state.discovered.insert("/tmp".into());
    assert!(!state.discovering("/tmp"));
    state.in_flight.insert("/tmp".into());
    assert!(state.discovering("/tmp"));
    state.in_flight.clear();
    state.profile_due = Some(1.0);
    assert!(state.discovering("/tmp"));
    state.profile_due = None;
    state.live = false;
    assert!(!state.discovering("/tmp"));
}

#[test]
fn loads_global_servers_with_repo_overrides() {
    let root = temp_dir("global");
    let repo = root.join("repo");
    let config = root.join("config");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&config).unwrap();
    let global = config.join("mcp.json");
    fs::write(
        &global,
        r#"{
            "mcpServers": {
                "global": {"url": "https://global.test/${GLOBAL_TOKEN}"},
                "shared": {"url": "https://global.test/shared"},
                "oauth": {
                    "type": "http",
                    "url": "https://oauth.test",
                    "oauth": {"clientId": "client", "callbackPort": 3118}
                },
                "local": {"command": "tool", "args": ["--flag"]},
                "off": {"url": "https://off.test", "oauth": false}
            }
        }"#,
    )
    .unwrap();
    fs::write(repo.join(".env.mcp"), "GLOBAL_TOKEN=from-env\n").unwrap();
    fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"shared":{"url":"https://repo.test"}}}"#).unwrap();
    let loaded = load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&global), None).unwrap();
    assert_eq!(loaded.local, ["shared".to_owned()].into_iter().collect());
    let configs = loaded.configs;
    assert_eq!(configs["global"]["url"], "https://global.test/from-env");
    assert_eq!(configs["shared"]["url"], "https://repo.test");
    assert_eq!(configs["oauth"]["oauth"]["client_id"], "client");
    assert_eq!(configs["oauth"]["oauth"]["callback_port"], 3118);
    assert_eq!(configs["local"]["cwd"], json!(repo.to_string_lossy()));
    assert_eq!(configs["off"]["oauth"], false);
    assert!(load_focus_with_env(repo.to_str().unwrap(), &Env::new(), Some(&config.join("missing.json")), None).unwrap().configs.len() == 1);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn focus_tracks_navigation_tools() {
    let root = temp_dir("focus");
    let repo = root.join("repo");
    let other = root.join("other");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".mcp.json"), "{}").unwrap();
    fs::create_dir_all(other.join(".git")).unwrap();
    let repo_text = repo.to_string_lossy().into_owned();
    let other_text = other.to_string_lossy().into_owned();
    let page = json!({"data": [
        {"id": "m1", "type": "assistant", "time": {"created": 1}, "content": [
            {"type": "tool", "id": "t1", "name": "shell", "time": {"ran": 1}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}},
            {"type": "tool", "id": "t2", "name": "read", "time": {"ran": 2}, "state": {"status": "completed", "input": {"path": format!("{other_text}/file.txt")}, "content": []}}
        ]}
    ]});
    let transcript = opencode_kit::model::Transcript::new("ses_focus".into(), opencode_kit::model::parse_messages(&page));
    let mut s = crate::testing::app();
    s.mcp_json = State::default();
    let location = root.to_string_lossy().into_owned();
    s.directory = location.clone();
    s.active = Some("ses_focus".into());
    s.transcripts.insert("ses_focus".into(), transcript);
    assert_eq!(focus_directory(&s, &location), other_text);
    let page = json!({"data": [
        {"id": "m2", "type": "assistant", "time": {"created": 2}, "content": [
            {"type": "tool", "id": "t3", "name": "shell", "time": {"ran": 3}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}}
        ]}
    ]});
    let extra = opencode_kit::model::parse_messages(&page);
    s.transcripts.get_mut("ses_focus").unwrap().messages.extend(extra);
    assert_eq!(focus_directory(&s, &location), repo_text);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn sync_loads_focused_repo_into_session_location() {
    use std::io::Write as _;
    let root = temp_dir("focus-sync");
    let repo = root.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".env.mcp"), "TOKEN=from-repo\n").unwrap();
    fs::write(repo.join(".mcp.json"), r#"{"mcpServers":{"docs":{"url":"https://example.test/${TOKEN}"}}}"#).unwrap();
    let location_text = root.to_string_lossy().into_owned();
    let repo_text = repo.to_string_lossy().into_owned();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (line, body) = read_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = tx.send((line, body));
    });
    let mut s = crate::testing::app();
    s.mcp_json = State::default();
    s.directory = location_text.clone();
    s.active = Some("ses_focus".into());
    let page = json!({"data": [
        {"id": "m1", "type": "assistant", "time": {"created": 1}, "content": [
            {"type": "tool", "id": "t1", "name": "shell", "time": {"ran": 1}, "state": {"status": "completed", "input": {"command": "ls", "workdir": repo_text}, "content": []}}
        ]}
    ]});
    let transcript = opencode_kit::model::Transcript::new("ses_focus".into(), opencode_kit::model::parse_messages(&page));
    s.transcripts.insert("ses_focus".into(), transcript);
    let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
        std::ops::ControlFlow::Continue(())
    });
    let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
        std::ops::ControlFlow::Continue(())
    });
    let (_inbox_tx, inbox) = channel();
    s.conn = crate::app::link::Conn::Live(crate::app::link::Link {
        server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
        reads,
        writes,
        inbox,
    });
    s.clock = 1.0;
    poll(&mut s);
    let (line, body) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert!(
        line.starts_with(&format!(
            "PUT /api/experimental/mcp/docs?location%5Bdirectory%5D={}",
            encode_component(&location_text)
        )),
        "{line}"
    );
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["config"]["url"], "https://example.test/from-repo");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn toggle_replies_update_manual_overrides() {
    use opencode_feature_mcp::{McpReply, Toggle, ToggleOutcome};
    use opencode_kit::integration::{McpServer, McpStatus};
    use opencode_kit::servers::ServerKey;
    use rune::machine::Attempt;
    let reply = |status: McpStatus| McpReply::ToggleSettled {
        toggle: Toggle {
            sign_out: false,
            server: ServerKey::sidecar(),
            dir: "/tmp".into(),
            name: "docs".into(),
            attempt: Attempt(0),
        },
        outcome: ToggleOutcome::Listed {
            list: vec![McpServer { name: "docs".into(), status, integration: None }],
            started: None,
        },
    };
    assert_eq!(override_from_reply(&reply(McpStatus::Disabled)), Some(("docs".into(), true)));
    assert_eq!(override_from_reply(&reply(McpStatus::Connected)), Some(("docs".into(), false)));
    assert_eq!(override_from_reply(&reply(McpStatus::Pending)), Some(("docs".into(), false)));
}

fn open_mcp_dialog(s: &mut crate::app::App, dir: &str) {
    s.mcp.mcp.open = Some(opencode_feature_mcp::Dialog {
        server: opencode_kit::servers::ServerKey::sidecar(),
        dir: dir.to_owned(),
        search: rune::TextEdit::new(""),
        active: None,
        detail: opencode_feature_mcp::Detail::Closed,
    });
}

fn profile_app(name: &str) -> (crate::app::App, PathBuf, PathBuf, String) {
    let root = temp_dir(&format!("{name}-root"));
    let config = temp_dir(&format!("{name}-config"));
    let global = config.join("mcp.json");
    fs::write(
        &global,
        r#"{
            "mcpServers": {},
            "profiles": {
                "work": {"mcpServers": {"notion": {"url": "https://notion.test"}}},
                "personal": {"mcpServers": {}}
            }
        }"#,
    )
    .unwrap();
    let root_text = root.to_string_lossy().into_owned();
    let work = load_focus_with_env(&root_text, &Env::new(), Some(&global), Some("work")).unwrap().configs;
    let mut s = crate::testing::app();
    s.mcp_json = State::default();
    s.mcp_json.global = Some(global.clone());
    s.mcp_json.set_profiles(vec!["work".into(), "personal".into()]);
    s.mcp_json.profile = Some("work".into());
    s.mcp_json.live = true;
    s.mcp_json.applied.insert(root_text.clone(), work);
    s.directory = root_text.clone();
    (s, root, config, root_text)
}

fn mock_mcp_server() -> (std::net::SocketAddr, Receiver<(String, String)>, std::thread::JoinHandle<()>) {
    use std::io::Write as _;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (line, body) = read_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = tx.send((line, body));
    });
    (addr, rx, handle)
}

fn connect_mcp_server(s: &mut crate::app::App, addr: std::net::SocketAddr) {
    let reads = opencode_kit::async_task::async_queue("test-reads", |_: opencode_kit::client::Request| async {
        std::ops::ControlFlow::Continue(())
    });
    let writes = opencode_kit::async_task::async_queue("test-writes", |_: opencode_kit::client::Write| async {
        std::ops::ControlFlow::Continue(())
    });
    let (_inbox_tx, inbox) = channel();
    s.conn = crate::app::link::Conn::Live(crate::app::link::Link {
        server: opencode_kit::client::Server::anonymous(&format!("http://{addr}")),
        reads,
        writes,
        inbox,
    });
}

#[test]
fn profile_switches_wait_for_a_pause_then_apply_the_last_one() {
    let (mut s, root, config, root_text) = profile_app("profile-debounce");
    open_mcp_dialog(&mut s, &root_text);
    let (addr, rx, handle) = mock_mcp_server();
    connect_mcp_server(&mut s, addr);
    let mut tx = rune::Tx::default();
    s.clock = 10.0;
    assert!(s.set_mcp_profile("personal", &mut tx));
    poll(&mut s);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    s.clock = 11.0;
    assert!(s.set_mcp_profile("work", &mut tx));
    poll(&mut s);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    s.clock = 11.5;
    assert!(s.set_mcp_profile("personal", &mut tx));
    poll(&mut s);
    s.clock = 13.0;
    poll(&mut s);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    s.clock = 13.5;
    poll(&mut s);
    let (line, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert!(line.starts_with("DELETE /api/experimental/mcp/notion?"), "{line}");
    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&config).unwrap();
}

#[test]
fn closing_the_dialog_applies_a_pending_profile_switch() {
    let (mut s, root, config, root_text) = profile_app("profile-close");
    open_mcp_dialog(&mut s, &root_text);
    let (addr, rx, handle) = mock_mcp_server();
    connect_mcp_server(&mut s, addr);
    let mut tx = rune::Tx::default();
    s.clock = 10.0;
    assert!(s.set_mcp_profile("personal", &mut tx));
    poll(&mut s);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    s.mcp.mcp.open = None;
    s.clock = 10.1;
    poll(&mut s);
    let (line, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    handle.join().unwrap();
    assert!(line.starts_with("DELETE /api/experimental/mcp/notion?"), "{line}");
    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&config).unwrap();
}
