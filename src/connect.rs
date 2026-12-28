use std::sync::mpsc::{Receiver, Sender, channel};

use opencode_feature_connect::{self as connect, Catalogs, Connect, ConnectHost, ConnectJob, ConnectReply, PickerReads};
use opencode_kit::model::{Model, ModelRef};
use opencode_pickers::{ModelAction, PickerHost};
use rune::{Cx, El, KeyEvent, Tx};
use serde_json::Value;
use session_view::palette::Pal;

use crate::app::App;

pub const PREFIX: &str = "cubby.connect:";

pub struct State {
    pub connect: Connect,
    pub catalogs: Catalogs,
    pub reads: PickerReads,
    pub shortcuts: Vec<&'static str>,
    replies: (Sender<ConnectReply>, Receiver<ConnectReply>),
}

impl State {
    pub fn new(providers: &[String]) -> Self {
        Self {
            connect: Connect::default(),
            catalogs: Catalogs::default(),
            reads: PickerReads::default(),
            shortcuts: providers.iter().map(|p| &*Box::leak(format!("{PREFIX}{p}").into_boxed_str())).collect(),
            replies: channel(),
        }
    }
}

impl App {
    pub fn open_connect(&mut self, provider: Option<&str>, tx: &mut Tx) {
        if self.link().is_none() {
            self.status = Some("Providers need a live opencode server".into());
            return;
        }
        self.nav = None;
        let dir = Some(ConnectHost::active_directory(self));
        connect::sync_catalogs(self, dir);
        connect::open(self, provider, false, tx);
    }

    pub fn run_connect_command(&mut self, id: &str, tx: &mut Tx) -> bool {
        let Some(provider) = id.strip_prefix(PREFIX) else { return false };
        self.open_connect(Some(provider), tx);
        true
    }

    pub fn provider_title(&self, id: &str) -> String {
        self.pickers.catalog.providers.get(id).map(|n| n.to_string()).unwrap_or_else(|| id.to_owned())
    }

    fn pick_model(&mut self, key: &str, model: ModelRef) {
        let scope = PickerHost::picker_scope(self);
        let draft = self.picker_draft();
        let mut selection = self.selection();
        selection.model = model;
        self.pickers.prefs.picked(key);
        self.pickers.pick(scope, selection, draft);
    }
}

impl ConnectHost for App {
    fn connect(&self) -> &Connect {
        &self.providers.connect
    }
    fn connect_mut(&mut self) -> &mut Connect {
        &mut self.providers.connect
    }
    fn catalogs(&self) -> &Catalogs {
        &self.providers.catalogs
    }
    fn catalogs_mut(&mut self) -> &mut Catalogs {
        &mut self.providers.catalogs
    }
    fn active_directory(&self) -> String {
        self.active.as_deref().and_then(|id| self.session_dir(id)).unwrap_or_else(|| self.directory.clone())
    }
    fn agent_directory(&self) -> Option<String> {
        Some(self.active_directory()).filter(|d| !d.is_empty())
    }
    fn server_connected(&self) -> bool {
        self.link().is_some()
    }
    fn picker_scope(&self) -> String {
        PickerHost::picker_scope(self)
    }
    fn auth_host(&self) -> connect::AuthHost {
        match self.remote.selected() {
            Some(r) if !crate::remote::loopback(&r.url) => connect::AuthHost::Remote(r.name.clone()),
            _ => connect::AuthHost::Local,
        }
    }
    fn current_model_key(&self) -> Option<String> {
        let m = self.selection().model;
        (!m.id.is_empty()).then(|| format!("{}:{}", m.provider, m.id))
    }
    fn select_free_model(&mut self, provider: &str, id: &str, _tx: &mut Tx) {
        let model = ModelRef { id: id.to_owned(), provider: provider.to_owned(), variant: String::new() };
        self.pick_model(&format!("{provider}:{id}"), model);
    }
    fn models(&self) -> &[Model] {
        &self.pickers.catalog.models
    }
    fn load_providers(&mut self, list: &Value) {
        self.pickers.load_providers(list);
    }
    fn load_config(&mut self, list: &Value) {
        self.pickers.load_config(list);
    }
    fn load_models(&mut self, list: &Value) {
        self.pickers.load_models(list);
    }
    fn load_agents(&mut self, list: &Value) {
        self.pickers.load_agents(list);
    }
    fn finish_picker_batch(&mut self) {
        self.pickers.sync_model_groups();
    }
    fn reveal_models(&mut self, keys: &[String]) {
        self.pickers.prefs.set_visibility(keys.iter().map(String::as_str), true);
    }
    fn apply_connected_model(&mut self, key: &str, variant: Option<&str>, _scope: Option<&str>, tx: &mut Tx) {
        let Some(model) = self.pickers.catalog.models.iter().find(|m| m.key.as_ref() == key).map(|m| ModelRef {
            id: m.id().to_owned(),
            provider: m.provider().to_owned(),
            variant: variant.unwrap_or_default().to_owned(),
        }) else {
            return;
        };
        self.pick_model(key, model);
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
    }
    fn on_catalogs_changed(&mut self, server: &opencode_kit::servers::ServerKey, tx: &mut Tx) {
        self.reload_catalog();
        connect::catalogs_changed_on(self, server, tx);
    }
    fn picker_reads(&self) -> &PickerReads {
        &self.providers.reads
    }
    fn picker_reads_mut(&mut self) -> &mut PickerReads {
        &mut self.providers.reads
    }
    fn before_dialog_open(&mut self) {
        self.close_picker(false);
        self.edit.focused = false;
    }
    fn auto_focus_composer(&mut self, tx: &mut Tx) {
        self.edit.focused = true;
        tx.focus("prompt", tx.focus_visible());
    }
    fn open_external(&mut self, url: &str, tx: &mut Tx) -> bool {
        tx.open_url_redacted(url).is_ok()
    }
    fn spawn_job(&mut self, job: ConnectJob) {
        let send = self.providers.replies.0.clone();
        let waker = self.waker.clone();
        let (delay, request, reply) = match job {
            ConnectJob::Server { delay, request } => (delay, Some(request), None),
            ConnectJob::Timer { delay, reply } => (delay, None, Some(reply)),
            ConnectJob::Defer { reply } => (std::time::Duration::ZERO, None, Some(reply)),
        };
        let server = self.link().map(|l| l.server.clone());
        if request.is_some() && server.is_none() {
            return;
        }
        let _ = opencode_kit::async_task::spawn_async("cubby-connect", async move {
            if !delay.is_zero() {
                opencode_kit::async_task::sleep_async(delay).await;
            }
            let reply = match (request, server) {
                (Some(request), Some(srv)) => connect::execute_request(&srv, request).await,
                _ => reply.unwrap_or(ConnectReply::None),
            };
            let _ = send.send(reply);
            if let Some(w) = waker {
                w();
            }
        });
    }
}

pub fn picker_actions() -> Vec<ModelAction> {
    vec![ModelAction::Connect, ModelAction::Manage]
}

pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let mut changed = false;
    while let Ok(reply) = s.providers.replies.1.try_recv() {
        connect::apply_reply(s, reply, tx);
        changed = true;
    }
    changed
}

pub fn key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    !matches!(s.providers.connect.modal, connect::Modal::Closed) && connect::key(s, ev, tx)
}

const DIALOG_TOP: f32 = 96.0;

pub fn overlays(s: &App, p: &Pal, cx: &Cx<App>) -> Vec<El> {
    let mut out = connect::view::layer(s, p, cx);
    if out.len() > 1 {
        let [safe_top, ..] = opencode_ui::style::safe_area();
        let top = (opencode_ui::style::dialog_top_inset() - safe_top).max(0.0) + DIALOG_TOP;
        let layer = out.remove(1).absolute(0.0, top);
        out.insert(1, layer);
    }
    out.extend(connect::welcome::layer(s, p, cx));
    out.extend(connect::usage_limit::layer(s, p, cx));
    out
}
