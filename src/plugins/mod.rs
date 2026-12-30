mod highlight;
pub(crate) mod nodes;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use opencode_kit::client::Server;
use opencode_plugin_runtime::js::{arg_str, decode_data, json_into_data, json_to_val, method, val_to_data};
use opencode_plugin_runtime::ui_nodes::{base_nodes, dialog_header, node};
use rune_psychoscript::bridge::{DirectArgs, HostCtx, Val};
use rune_psychoscript::{Data, Host, JsResult, Script, ScriptOptions, Sources};
use serde_json::{Value, json};

const HOST_JS: &str = include_str!("host.ts");
const HOST_FILE: &str = "__cubby_host.ts";

const CONTEXT: &[(&str, &str)] = &[
    ("analyze.js", include_str!("../../plugins/context/analyze.js")),
    ("export.js", include_str!("../../plugins/context/export.js")),
    ("indicator.js", include_str!("../../plugins/context/indicator.js")),
    ("init.js", include_str!("../../plugins/context/init.js")),
    ("json.js", include_str!("../../plugins/context/json.js")),
    ("palette.js", include_str!("../../plugins/context/palette.js")),
    ("raw_modal.js", include_str!("../../plugins/context/raw_modal.js")),
    ("raw_modal_views.js", include_str!("../../plugins/context/raw_modal_views.js")),
    ("sprites.js", include_str!("../../plugins/context/sprites.js")),
    ("tab.js", include_str!("../../plugins/context/tab.js")),
    ("tab_charts.js", include_str!("../../plugins/context/tab_charts.js")),
    ("tab_ledger.js", include_str!("../../plugins/context/tab_ledger.js")),
    ("tab_shared.js", include_str!("../../plugins/context/tab_shared.js")),
    ("tool_defs.ts", include_str!("../../plugins/context/tool_defs.ts")),
];
const VIM: &[(&str, &str)] = &[
    ("init.ts", include_str!("../../plugins/vim/init.ts")),
    ("motions.ts", include_str!("../../plugins/vim/motions.ts")),
];
const TASK_REVIEW: &[(&str, &str)] = &[
    ("init.ts", include_str!("../../plugins/task-review/init.ts")),
    ("comments.ts", include_str!("../../plugins/task-review/comments.ts")),
    ("definitions.ts", include_str!("../../plugins/task-review/definitions.ts")),
    ("diff_view.ts", include_str!("../../plugins/task-review/diff_view.ts")),
    ("feedback.ts", include_str!("../../plugins/task-review/feedback.ts")),
    ("header.ts", include_str!("../../plugins/task-review/header.ts")),
    ("keys.ts", include_str!("../../plugins/task-review/keys.ts")),
    ("loading.ts", include_str!("../../plugins/task-review/loading.ts")),
    ("motions.ts", include_str!("../../plugins/vim/motions.ts")),
    ("patch.ts", include_str!("../../plugins/task-review/patch.ts")),
    ("selection.ts", include_str!("../../plugins/task-review/selection.ts")),
    ("sidebar.ts", include_str!("../../plugins/task-review/sidebar.ts")),
    ("state.ts", include_str!("../../plugins/task-review/state.ts")),
    ("style.ts", include_str!("../../plugins/task-review/style.ts")),
    ("tree.ts", include_str!("../../plugins/task-review/tree.ts")),
    ("vim.ts", include_str!("../../plugins/task-review/vim.ts")),
    ("words.ts", include_str!("../../plugins/task-review/words.ts")),
];

struct Embedded {
    id: &'static str,
    entry: &'static str,
    sources: &'static [(&'static str, &'static str)],
    catalog: &'static str,
}

const EMBEDDED: &[Embedded] = &[
    Embedded { id: "context", entry: "init.js", sources: CONTEXT, catalog: include_str!("../../plugins/context/locales/en.json") },
    Embedded { id: "vim", entry: "init.ts", sources: VIM, catalog: "{}" },
    Embedded { id: "task-review", entry: "init.ts", sources: TASK_REVIEW, catalog: "{}" },
];

#[derive(serde::Deserialize)]
struct Manifest {
    id: String,
    #[serde(default = "default_entry")]
    entry: String,
}

fn default_entry() -> String {
    "init.js".into()
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct PanelInfo {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
pub struct CommandInfo {
    pub id: String,
    pub title: String,
    pub slash: Option<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug)]
pub struct Action {
    pub plugin: String,
    pub kind: String,
    pub data: Value,
}

#[derive(Default)]
pub struct Shared {
    pub state: Value,
    pub actions: Vec<Action>,
    pub contributed: bool,
    pub server: Option<Server>,
    pub dark: bool,
    pub waker: Option<rune::Waker>,
    pub options: std::collections::HashMap<String, Value>,
}

pub type SharedRef = Rc<RefCell<Shared>>;

pub struct Plugin {
    pub id: String,
    pub dir: Option<PathBuf>,
    pub script: Script,
    pub panels: Vec<PanelInfo>,
    pub commands: Vec<CommandInfo>,
    pub keys: bool,
    pub panel_keys: bool,
}

pub struct Plugins {
    pub list: Vec<Plugin>,
    pub shared: SharedRef,
    stamp: u64,
}

impl Default for Plugins {
    fn default() -> Self {
        Plugins { list: Vec::new(), shared: Rc::new(RefCell::new(Shared { state: json!({}), ..Shared::default() })), stamp: 0 }
    }
}

pub fn user_dir() -> Option<PathBuf> {
    crate::config::path().and_then(|p| p.parent().map(|d| d.join("plugins")))
}

fn local<'a>(key: Option<&'a str>, id: &str) -> Option<&'a str> {
    key?.strip_prefix(id)?.strip_prefix(':')
}

fn palette(name: &str, dark: bool) -> Option<rune::Color> {
    highlight::color(name, dark).or_else(|| opencode_plugin_runtime::theme::palette(name, dark))
}

fn hex(c: rune::Color) -> String {
    let q = |v: f32| (rune::color::srgb_encode(v).clamp(0.0, 1.0) * 255.0).round() as u8;
    let (r, g, b, a) = (q(c.r), q(c.g), q(c.b), (c.a.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

fn arg_json(ctx: &HostCtx<'_>, args: DirectArgs<'_>, i: usize) -> Value {
    if i >= args.len() {
        return Value::Null;
    }
    val_to_data(ctx, args.get(i)).ok().and_then(|d| decode_data::<Value>(&d).ok()).unwrap_or(Value::Null)
}

fn ret(ctx: &mut HostCtx<'_>, v: &Value) -> JsResult<Val> {
    Ok(json_to_val(ctx, v))
}

fn plugin_state(shared: &Shared, id: &str) -> Value {
    let mut state = shared.state.clone();
    if let Some(obj) = state.as_object_mut() {
        let panel = local(obj.get("panelKey").and_then(Value::as_str), id).map(str::to_owned);
        obj.insert("panel".into(), panel.map_or(Value::Null, Value::String));
    }
    state
}

fn request(server: Server, method: String, path: String, body: Value, timeout: Option<f64>) -> Value {
    let method: &'static str = match method.to_ascii_uppercase().as_str() {
        "GET" => "GET",
        "HEAD" => "HEAD",
        "PATCH" => "PATCH",
        "PUT" => "PUT",
        "DELETE" => "DELETE",
        _ => "POST",
    };
    let body = (!body.is_null() && method != "GET" && method != "HEAD").then_some(body);
    let timeout = timeout
        .filter(|t| t.is_finite() && *t > 0.0)
        .and_then(|t| std::time::Duration::try_from_secs_f64(t.clamp(1.0, 300.0)).ok());
    let run = async move { server.plugin_request(method, &path, body, None, &[], timeout).await };
    match opencode_kit::async_task::block_on_fast(run) {
        Ok((status, json, text)) => {
            let ok = (200..300).contains(&status);
            let error = (!ok).then(|| {
                json.as_ref()
                    .and_then(|v| v["message"].as_str().or_else(|| v["error"].as_str()))
                    .map_or_else(|| format!("HTTP {status}"), str::to_owned)
            });
            json!({"ok": ok, "status": status, "json": json, "text": text, "error": error})
        }
        Err(e) => failure(&e.to_string()),
    }
}

fn arg<T: serde::de::DeserializeOwned>(ctx: &HostCtx<'_>, args: &[Val], i: usize) -> Option<T> {
    val_to_data(ctx, *args.get(i)?).ok().and_then(|d| decode_data(&d).ok())
}

fn text(ctx: &HostCtx<'_>, args: &[Val], i: usize) -> Option<String> {
    args.get(i).and_then(|v| ctx.as_str(*v))
}

fn failure(error: &str) -> Value {
    json!({"ok": false, "status": 0, "json": null, "text": "", "error": error})
}

fn bind_state(ctx: &mut HostCtx<'_>, obj: Val, id: &str, entry: &str, catalog: &Value, shared: &SharedRef) {
    let id = id.to_owned();
    {
        let id = id.clone();
        method(ctx, obj, "id", move |ctx, _| Ok(ctx.new_str(&id)));
    }
    {
        let entry = format!("./{}", entry.trim_start_matches("./"));
        method(ctx, obj, "entry", move |ctx, _| Ok(ctx.new_str(&entry)));
    }
    {
        let shared = shared.clone();
        let id = id.clone();
        method(ctx, obj, "options", move |ctx, _| {
            let options = shared.borrow().options.get(&id).cloned().unwrap_or_else(|| json!({}));
            ret(ctx, &options)
        });
    }
    {
        let catalog = catalog.clone();
        method(ctx, obj, "catalog", move |ctx, _| ret(ctx, &catalog));
    }
    {
        let shared = shared.clone();
        let id = id.clone();
        method(ctx, obj, "state", move |ctx, _| {
            let state = plugin_state(&shared.borrow(), &id);
            ret(ctx, &state)
        });
    }
    {
        let shared = shared.clone();
        method(ctx, obj, "contributed", move |_ctx, _| {
            shared.borrow_mut().contributed = true;
            Ok(Val::UNDEFINED)
        });
    }
    {
        let shared = shared.clone();
        method(ctx, obj, "resolve", move |ctx, args| {
            let name = arg_str(ctx, args, 0)?;
            let dark = shared.borrow().dark;
            let out = if name.starts_with('#') {
                name
            } else {
                palette(&name, dark).map_or_else(|| "#808080ff".to_owned(), hex)
            };
            Ok(ctx.new_str(&out))
        });
    }
    {
        let shared = shared.clone();
        let id = id.clone();
        method(ctx, obj, "act", move |ctx, args| {
            let kind = arg_str(ctx, args, 0)?;
            let data = arg_json(ctx, args, 1);
            let mut sh = shared.borrow_mut();
            sh.actions.push(Action { plugin: id.clone(), kind, data });
            if let Some(w) = &sh.waker {
                w();
            }
            Ok(Val::UNDEFINED)
        });
    }
    {
        let shared = shared.clone();
        method(ctx, obj, "patchComposer", move |ctx, args| {
            let patch = arg_json(ctx, args, 0);
            let mut sh = shared.borrow_mut();
            if let (Some(c), Some(p)) = (sh.state.get_mut("composer").and_then(Value::as_object_mut), patch.as_object()) {
                for (k, v) in p {
                    c.insert(k.clone(), v.clone());
                }
            }
            Ok(Val::UNDEFINED)
        });
    }
    method(ctx, obj, "highlight", move |ctx, args| {
        let path = arg_str(ctx, args, 0)?;
        let blocks: Vec<String> = serde_json::from_value(arg_json(ctx, args, 1)).unwrap_or_default();
        ret(ctx, &json!(highlight::blocks(&path, &blocks)))
    });
}

fn bind_tasks(host: &mut Host<'_>, obj: Val, shared: &SharedRef) -> JsResult<()> {
    let shared = shared.clone();
    let request = host.async_function("request", move |ctx, args, done| {
        let method = text(ctx, &args, 0).unwrap_or_default();
        let path = text(ctx, &args, 1).unwrap_or_default();
        let body = arg(ctx, &args, 2).unwrap_or(Value::Null);
        let timeout = arg(ctx, &args, 3);
        let server = shared.borrow().server.clone();
        let Some(server) = server else {
            done.complete(json_into_data(failure("not connected")));
            return Ok(());
        };
        std::thread::spawn(move || done.complete(json_into_data(request(server, method, path, body, timeout))));
        Ok(())
    })?;
    let review = host.async_function("review", |ctx, args, done| {
        let dirs: Vec<String> = arg(ctx, &args, 0).unwrap_or_default();
        let mode = text(ctx, &args, 1).unwrap_or_else(|| "working".into());
        std::thread::spawn(move || done.complete(json_into_data(crate::task_review::diff(&dirs, &mode))));
        Ok(())
    })?;
    let read_file = host.async_function("readFile", |ctx, args, done| {
        let dir = text(ctx, &args, 0).unwrap_or_default();
        let path = text(ctx, &args, 1).unwrap_or_default();
        std::thread::spawn(move || done.complete(json_into_data(crate::task_review::read_file(&dir, &path))));
        Ok(())
    })?;
    let definitions = host.async_function("definitions", |ctx, args, done| {
        let dirs: Vec<String> = arg(ctx, &args, 0).unwrap_or_default();
        let word = text(ctx, &args, 1).unwrap_or_default();
        std::thread::spawn(move || done.complete(json_into_data(crate::task_review::definitions(&dirs, &word))));
        Ok(())
    })?;
    let ctx = host.ctx();
    ctx.obj_set_str(obj, "request", request);
    ctx.obj_set_str(obj, "review", review);
    ctx.obj_set_str(obj, "readFile", read_file);
    ctx.obj_set_str(obj, "definitions", definitions);
    Ok(())
}

fn options(id: String, entry: String, catalog: Value, shared: SharedRef) -> ScriptOptions {
    let log_id = id.clone();
    let mut opts = ScriptOptions::new();
    for node in base_nodes::<crate::app::App>(|_| Vec::new()) {
        opts = opts.node(node);
    }
    opts = opts
        .node(node("dialogHeader", |a| {
            dialog_header(a, |close| {
                close.cursor(rune::Cursor::Pointer).on_press(|s: &mut crate::app::App, tx: &mut rune::Tx| s.dismiss_plugin_dialog(tx))
            })
        }))
        .node(node("field", nodes::field))
        .node(node("markdown", nodes::markdown))
        .node(node("code", nodes::code));
    opts
        .strict_props(false)
        .palette(Rc::new(palette))
        .on_log(move |level, line| eprintln!("cubby plugin {log_id} {level:?}: {line}"))
        .setup(move |host| {
            opencode_plugin_runtime::contribs::register_modules(host)?;
            let ctx = host.ctx();
            let obj = ctx.new_object(12);
            bind_state(ctx, obj, &id, &entry, &catalog, &shared);
            bind_tasks(host, obj, &shared)?;
            host.register_module("@cubby/native", obj);
            Ok(())
        })
}

fn load(id: String, dir: Option<PathBuf>, mut sources: Sources, entry: String, catalog: Value, shared: SharedRef) -> Plugin {
    sources.insert(HOST_FILE, HOST_JS);
    let sources = sources.entry(HOST_FILE);
    let script = Script::with_options(&id, sources, options(id.clone(), entry, catalog, shared));
    Plugin { id, dir, script, panels: Vec::new(), commands: Vec::new(), keys: false, panel_keys: false }
}

fn read_catalog(dir: &Path) -> Value {
    std::fs::read_to_string(dir.join("locales").join("en.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn load_dir(dir: &Path, shared: &SharedRef) -> Result<Plugin, String> {
    let manifest = std::fs::read_to_string(dir.join("plugin.toml")).map_err(|e| e.to_string())?;
    let manifest: Manifest = toml::from_str(&manifest).map_err(|e| e.to_string())?;
    let sources = Sources::from_dir(dir).map_err(|e| e.to_string())?;
    Ok(load(
        manifest.id,
        Some(dir.to_owned()),
        sources,
        manifest.entry,
        read_catalog(dir),
        shared.clone(),
    ))
}

impl Plugin {
    fn ask<const N: usize>(&self, name: &str, args: [Data; N]) -> bool {
        self.script.query(name, args).ok().and_then(|d| decode_data(&d).ok()).unwrap_or(false)
    }
}

impl Plugins {
    pub fn boot(&mut self, disabled: &[String], options: std::collections::HashMap<String, Value>, waker: Option<rune::Waker>) {
        self.shared.borrow_mut().waker = waker.clone();
        self.shared.borrow_mut().options = options;
        let off = |id: &str| disabled.iter().any(|d| d == id);
        for e in EMBEDDED.iter().filter(|e| !off(e.id)) {
            let sources = e.sources.iter().fold(Sources::new(), |s, (name, src)| s.with(*name, *src));
            let catalog = serde_json::from_str(e.catalog).unwrap_or_else(|_| json!({}));
            self.list.push(load(e.id.into(), None, sources, e.entry.into(), catalog, self.shared.clone()));
        }
        if let Some(root) = user_dir()
            && let Ok(read) = std::fs::read_dir(&root)
        {
            let mut dirs: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("plugin.toml").is_file()).collect();
            dirs.sort();
            for dir in dirs {
                match load_dir(&dir, &self.shared) {
                    Ok(p) if !off(&p.id) => {
                        self.list.retain(|q| q.id != p.id);
                        self.list.push(p);
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("cubby: plugin {}: {e}", dir.display()),
                }
            }
        }
        for p in &self.list {
            if let Some(w) = &waker {
                p.script.set_waker(w.clone());
            }
            if let Some(dir) = &p.dir
                && let Err(e) = p.script.watch(dir)
            {
                eprintln!("cubby: not watching plugin {}: {e}", p.id);
            }
        }
        self.refresh();
    }

    pub fn refresh(&mut self) {
        for p in &mut self.list {
            if let Ok(d) = p.script.query("panels", []) {
                p.panels = decode_data(&d).unwrap_or_default();
            }
            if let Ok(d) = p.script.query("commands", []) {
                p.commands = decode_data(&d).unwrap_or_default();
            }
            p.keys = p.ask("hasKeys", []);
            p.panel_keys = p.ask("hasPanelKeys", []);
        }
    }

    fn refresh_contributed(&mut self) -> bool {
        let contributed = std::mem::take(&mut self.shared.borrow_mut().contributed);
        if contributed {
            self.refresh();
        }
        contributed
    }

    pub fn set_state(&mut self, state: Value, stamp: u64, dark: bool, server: Option<Server>) -> bool {
        let mut sh = self.shared.borrow_mut();
        sh.server = server;
        sh.dark = dark;
        if stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        sh.state = state;
        drop(sh);
        for p in &self.list {
            p.script.set_palette(Rc::new(palette));
        }
        true
    }

    pub fn patch_composer(&self, composer: Value) {
        if let Some(obj) = self.shared.borrow_mut().state.as_object_mut() {
            obj.insert("composer".into(), composer);
        }
    }

    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = false;
        for p in &self.list {
            changed |= p.script.poll(now, tx);
        }
        self.refresh_contributed() || changed
    }

    pub fn take_actions(&self) -> Vec<Action> {
        std::mem::take(&mut self.shared.borrow_mut().actions)
    }

    pub fn find(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|p| p.id == id)
    }

    pub fn key(&mut self, ev: Data) -> bool {
        let handled = self.list.iter().filter(|p| p.keys).rev().any(|p| p.ask("key", [ev.clone()]));
        self.refresh_contributed();
        handled
    }

    pub fn any_keys(&self) -> bool {
        self.list.iter().any(|p| p.keys)
    }

    pub fn panel_key(&mut self, plugin: &str, ev: Data) -> bool {
        let Some(p) = self.list.iter().find(|p| p.id == plugin && p.panel_keys) else { return false };
        let handled = p.ask("panelKey", [ev]);
        self.refresh_contributed();
        handled
    }

    pub fn any_panel_keys(&self) -> bool {
        self.list.iter().any(|p| p.panel_keys)
    }

    pub fn text_changed(&self, text: &str) {
        for p in self.list.iter().filter(|p| p.keys) {
            let _ = p.script.call("textChanged", [Data::from(text)]);
        }
    }

    pub fn run_command(&self, plugin: usize, id: &str, input: Option<&str>) {
        if let Some(p) = self.list.get(plugin) {
            let _ = p.script.call("runCommand", [Data::from(id), input.map_or(Data::Nil, Data::from)]);
        }
    }
}
