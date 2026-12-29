mod highlight;
pub(crate) mod nodes;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use opencode_kit::client::Server;
use opencode_plugin_runtime::js::{arg_str, decode_data, json_to_val, val_to_data};
use rune_psychoscript::bridge::{DirectArgs, HostCtx, Val};
use rune_psychoscript::{Data, JsResult, Script, ScriptOptions, Sources};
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
    ("vim.ts", include_str!("../../plugins/task-review/vim.ts")),
];

const CONTEXT_CATALOG: &str = include_str!("../../plugins/context/locales/en.json");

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
        Err(e) => json!({"ok": false, "status": 0, "json": null, "text": "", "error": e}),
    }
}

fn options(id: String, entry: String, catalog: Value, shared: SharedRef) -> ScriptOptions {
    let log_id = id.clone();
    let mut opts = ScriptOptions::new();
    for node in opencode_plugin_runtime::ui_nodes::base_nodes::<crate::app::App>(|_| Vec::new()) {
        opts = opts.node(node);
    }
    opts = opts
        .node(opencode_plugin_runtime::ui_nodes::node("dialogHeader", |a| {
            opencode_plugin_runtime::ui_nodes::dialog_header(a, |close| {
                close.cursor(rune::Cursor::Pointer).on_press(|s: &mut crate::app::App, tx: &mut rune::Tx| s.dismiss_plugin_dialog(tx))
            })
        }))
        .node(opencode_plugin_runtime::ui_nodes::node("field", nodes::field))
        .node(opencode_plugin_runtime::ui_nodes::node("markdown", nodes::markdown))
        .node(opencode_plugin_runtime::ui_nodes::node("code", nodes::code));
    opts
        .strict_props(false)
        .palette(Rc::new(palette))
        .on_log(move |level, line| eprintln!("cubby plugin {log_id} {level:?}: {line}"))
        .setup(move |host| {
            opencode_plugin_runtime::contribs::register_modules(host)?;
            let ctx = host.ctx();
            let obj = ctx.new_object(12);
            {
                let id = id.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "id", move |ctx, _| Ok(ctx.new_str(&id)));
            }
            {
                let entry = format!("./{}", entry.trim_start_matches("./"));
                opencode_plugin_runtime::js::method(ctx, obj, "entry", move |ctx, _| Ok(ctx.new_str(&entry)));
            }
            {
                let shared = shared.clone();
                let id = id.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "options", move |ctx, _| {
                    let options = shared.borrow().options.get(&id).cloned().unwrap_or_else(|| json!({}));
                    ret(ctx, &options)
                });
            }
            {
                let catalog = catalog.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "catalog", move |ctx, _| ret(ctx, &catalog));
            }
            {
                let shared = shared.clone();
                let id = id.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "state", move |ctx, _| {
                    let state = plugin_state(&shared.borrow(), &id);
                    ret(ctx, &state)
                });
            }
            {
                let shared = shared.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "contributed", move |_ctx, _| {
                    shared.borrow_mut().contributed = true;
                    Ok(Val::UNDEFINED)
                });
            }
            {
                let shared = shared.clone();
                opencode_plugin_runtime::js::method(ctx, obj, "resolve", move |ctx, args| {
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
                opencode_plugin_runtime::js::method(ctx, obj, "act", move |ctx, args| {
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
                opencode_plugin_runtime::js::method(ctx, obj, "patchComposer", move |ctx, args| {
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
            opencode_plugin_runtime::js::method(ctx, obj, "highlight", move |ctx, args| {
                let path = arg_str(ctx, args, 0)?;
                let blocks: Vec<String> = serde_json::from_value(arg_json(ctx, args, 1)).unwrap_or_default();
                ret(ctx, &json!(highlight::blocks(&path, &blocks)))
            });
            let request_shared = shared.clone();
            let req = host.async_function("request", move |ctx, args, done| {
                let text = |i: usize| args.get(i).and_then(|v| ctx.as_str(*v)).unwrap_or_default();
                let method = text(0);
                let path = text(1);
                let body = args
                    .get(2)
                    .and_then(|v| val_to_data(ctx, *v).ok())
                    .and_then(|d| decode_data::<Value>(&d).ok())
                    .unwrap_or(Value::Null);
                let timeout = args
                    .get(3)
                    .and_then(|v| val_to_data(ctx, *v).ok())
                    .and_then(|d| decode_data::<f64>(&d).ok());
                let Some(server) = request_shared.borrow().server.clone() else {
                    done.complete(opencode_plugin_runtime::js::json_to_data(&json!({"ok": false, "status": 0, "json": null, "text": "", "error": "not connected"})));
                    return Ok(());
                };
                std::thread::spawn(move || {
                    let out = request(server, method, path, body, timeout);
                    done.complete(opencode_plugin_runtime::js::json_into_data(out));
                });
                Ok(())
            })?;
            let review = host.async_function("review", move |ctx, args, done| {
                let dirs = args
                    .first()
                    .and_then(|v| val_to_data(ctx, *v).ok())
                    .and_then(|d| decode_data::<Vec<String>>(&d).ok())
                    .unwrap_or_default();
                let mode = args.get(1).and_then(|v| ctx.as_str(*v)).unwrap_or_else(|| "working".into());
                std::thread::spawn(move || {
                    let out = crate::task_review::diff(&dirs, &mode);
                    done.complete(opencode_plugin_runtime::js::json_to_data(&out));
                });
                Ok(())
            })?;
            let read_file = host.async_function("readFile", move |ctx, args, done| {
                let dir = args.first().and_then(|v| ctx.as_str(*v)).unwrap_or_default();
                let path = args.get(1).and_then(|v| ctx.as_str(*v)).unwrap_or_default();
                std::thread::spawn(move || {
                    let out = crate::task_review::read_file(&dir, &path);
                    done.complete(opencode_plugin_runtime::js::json_to_data(&out));
                });
                Ok(())
            })?;
            let definitions = host.async_function("definitions", move |ctx, args, done| {
                let dirs = args
                    .first()
                    .and_then(|v| val_to_data(ctx, *v).ok())
                    .and_then(|d| decode_data::<Vec<String>>(&d).ok())
                    .unwrap_or_default();
                let word = args.get(1).and_then(|v| ctx.as_str(*v)).unwrap_or_default();
                std::thread::spawn(move || {
                    let out = crate::task_review::definitions(&dirs, &word);
                    done.complete(opencode_plugin_runtime::js::json_to_data(&out));
                });
                Ok(())
            })?;
            let ctx = host.ctx();
            ctx.obj_set_str(obj, "request", req);
            ctx.obj_set_str(obj, "review", review);
            ctx.obj_set_str(obj, "readFile", read_file);
            ctx.obj_set_str(obj, "definitions", definitions);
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

impl Plugins {
    pub fn boot(&mut self, disabled: &[String], options: std::collections::HashMap<String, Value>, waker: Option<rune::Waker>) {
        self.shared.borrow_mut().waker = waker.clone();
        self.shared.borrow_mut().options = options;
        let off = |id: &str| disabled.iter().any(|d| d == id);
        if !off("context") {
            let sources = CONTEXT.iter().fold(Sources::new(), |s, (name, src)| s.with(*name, *src));
            let catalog = serde_json::from_str(CONTEXT_CATALOG).unwrap_or_else(|_| json!({}));
            self.list.push(load("context".into(), None, sources, "init.js".into(), catalog, self.shared.clone()));
        }
        if !off("vim") {
            let sources = VIM.iter().fold(Sources::new(), |s, (name, src)| s.with(*name, *src));
            self.list.push(load("vim".into(), None, sources, "init.ts".into(), json!({}), self.shared.clone()));
        }
        if !off("task-review") {
            let sources = TASK_REVIEW.iter().fold(Sources::new(), |s, (name, src)| s.with(*name, *src));
            self.list.push(load("task-review".into(), None, sources, "init.ts".into(), json!({}), self.shared.clone()));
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
            p.keys = p.script.query("hasKeys", []).ok().and_then(|d| decode_data::<bool>(&d).ok()).unwrap_or(false);
            p.panel_keys = p.script.query("hasPanelKeys", []).ok().and_then(|d| decode_data::<bool>(&d).ok()).unwrap_or(false);
        }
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
        if std::mem::take(&mut self.shared.borrow_mut().contributed) {
            self.refresh();
            changed = true;
        }
        changed
    }

    pub fn take_actions(&self) -> Vec<Action> {
        std::mem::take(&mut self.shared.borrow_mut().actions)
    }

    pub fn find(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|p| p.id == id)
    }

    pub fn key(&mut self, ev: Data) -> bool {
        let mut handled = false;
        for p in self.list.iter().filter(|p| p.keys).rev() {
            if p.script.query("key", [ev.clone()]).ok().and_then(|d| decode_data::<bool>(&d).ok()).unwrap_or(false) {
                handled = true;
                break;
            }
        }
        if std::mem::take(&mut self.shared.borrow_mut().contributed) {
            self.refresh();
        }
        handled
    }

    pub fn any_keys(&self) -> bool {
        self.list.iter().any(|p| p.keys)
    }

    pub fn panel_key(&mut self, plugin: &str, ev: Data) -> bool {
        let Some(p) = self.list.iter().find(|p| p.id == plugin && p.panel_keys) else { return false };
        let handled = p.script.query("panelKey", [ev]).ok().and_then(|d| decode_data::<bool>(&d).ok()).unwrap_or(false);
        if std::mem::take(&mut self.shared.borrow_mut().contributed) {
            self.refresh();
        }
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
