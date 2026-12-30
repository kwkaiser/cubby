use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_kit::async_task::AsyncQueue;
use opencode_kit::client::{Incoming, Request, Server, Write};
use rune::{Tx, Waker};

use super::App;

pub struct Link {
    pub server: Server,
    pub reads: AsyncQueue<Request>,
    pub writes: AsyncQueue<Write>,
    pub inbox: Receiver<Incoming>,
}

pub enum Conn {
    Connecting(Receiver<Result<Server, String>>),
    Failed(String),
    Live(Link),
}

pub struct Catalog {
    pub providers: Option<String>,
    pub models: Option<String>,
    pub agents: Option<String>,
    pub config: Option<String>,
}

impl App {
    pub fn link(&self) -> Option<&Link> {
        match &self.conn {
            Conn::Live(link) => Some(link),
            _ => None,
        }
    }

    pub fn server(&self) -> Option<Server> {
        self.link().map(|link| link.server.clone())
    }

    pub fn read(&self, r: Request) {
        if let Some(link) = self.link() {
            let _ = link.reads.send(r);
        }
    }

    pub fn write(&self, w: Write) {
        if let Some(link) = self.link() {
            let _ = link.writes.send(w);
        }
    }

    pub fn set_media_fetch(&mut self, server: Server) {
        let media = server.clone();
        self.view.media.set_fetch(Arc::new(move |hash: &str| {
            let (media, hash) = (media.clone(), hash.to_owned());
            Box::pin(async move { media.media(&hash).await.map_err(|e| e.to_string()) })
        }));
        let files = server;
        self.view.media.markdown.set_fetch(
            Arc::new(move |directory: &str, path: &str| {
                let (files, directory, path) = (files.clone(), directory.to_owned(), path.to_owned());
                Box::pin(async move {
                    if let Some(item) = browser_policy::preview::artifact_address(&path) {
                        return files.get_bytes(&browser_policy::preview::artifact_view_path(&item)).await.map_err(|e| e.kind.to_string());
                    }
                    if opencode_kit::machine_path::is_machine_path(&path) {
                        return files.machine_file(&path).await.map_err(|e| e.kind.to_string());
                    }
                    if files.is_local() {
                        let abs = opencode_kit::path::absolute(&directory, &path);
                        if !browser_policy::verify_local_path(&abs).is_ok_and(|v| v.is_file) {
                            return Err("refused non-local or unsafe image path".to_owned());
                        }
                    }
                    let encoded = opencode_search::query::encode_fs_path(&path);
                    let dir = opencode_search::query::percent_encode(&directory);
                    files.get_bytes(&format!("/api/fs/read/{encoded}?location%5Bdirectory%5D={dir}")).await.map_err(|e| e.kind.to_string())
                })
            }),
            Arc::new(|url: &str| {
                let url = url.to_owned();
                Box::pin(async move { opencode_platform::web_fetch::get(&url).await })
            }),
        );
    }

    pub fn reload_catalog(&mut self) {
        if let Some(server) = self.server() {
            self.catalog = Some(fetch_catalog(server, self.waker.clone()));
        }
    }
}

pub fn poll_conn(s: &mut App, tx: &mut Tx) -> bool {
    let next = match &s.conn {
        Conn::Connecting(rx) => match rx.try_recv() {
            Ok(Ok(server)) => return go_live(s, server, tx),
            Ok(Err(e)) => Some(Conn::Failed(e)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Conn::Failed("connection thread died".into())),
        },
        _ => None,
    };
    let Some(next) = next else { return false };
    s.conn = next;
    tx.instant();
    true
}

pub fn go_live(s: &mut App, server: Server, tx: &mut Tx) -> bool {
    let Some(waker) = s.waker.clone() else { return false };
    let (reads, writes, inbox) = opencode_kit::client::connect(server.clone(), waker);
    s.conn = Conn::Live(Link { server: server.clone(), reads, writes, inbox });
    s.set_media_fetch(server);
    s.reload_catalog();
    opencode_feature_connect::sync_catalogs(s, None);
    s.refresh_sessions();
    s.request_active();
    tx.instant();
    true
}

fn fetch_catalog(server: Server, waker: Option<Waker>) -> Receiver<Catalog> {
    crate::ui::background("cubby-catalog", waker, async move {
        let get = |path: &'static str| {
            let server = server.clone();
            async move { server.get_text_ready(path).await.ok() }
        };
        Catalog {
            providers: get("/api/provider").await,
            models: get("/api/model").await,
            agents: get("/api/agent").await,
            config: get("/api/config").await,
        }
    })
}

fn data_slice(raw: &str) -> &str {
    #[derive(serde::Deserialize)]
    struct Envelope<'a> {
        #[serde(borrow)]
        data: &'a serde_json::value::RawValue,
    }
    match serde_json::from_str::<Envelope<'_>>(raw) {
        Ok(env) => env.data.get(),
        Err(_) => raw,
    }
}

pub fn poll_catalog(s: &mut App) -> bool {
    let Some(rx) = &s.catalog else { return false };
    let Ok(c) = rx.try_recv() else { return false };
    s.catalog = None;
    if let Some(raw) = &c.providers {
        s.pickers.load_providers_str(data_slice(raw));
    }
    if let Some(raw) = &c.config {
        s.pickers.load_config_str(data_slice(raw));
    }
    if let Some(raw) = &c.models {
        s.pickers.load_models_str(data_slice(raw));
    }
    if let Some(raw) = &c.agents {
        s.pickers.load_agents_str(data_slice(raw));
    }
    if c.models.is_some() {
        crate::default_model::catalog_landed(s);
    }
    true
}
