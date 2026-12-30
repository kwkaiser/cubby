use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_kit::client::Server;
use opencode_kit::model::ModelRef;
use opencode_kit::wire_error::WireError;
use opencode_pickers::{Effort, Selection};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::App;
use crate::config::Config;

const STATE_FILE: &str = "default_model.toml";
const SERVER_KEY: &str = "cubby_default_model";
const CONFIG_PATH: &str = "/api/config";
const UPDATE_PATH: &str = "/api/experimental/config";
const SPEC_PATH: &str = "/openapi.json";
const UNAVAILABLE_TOAST: &str = "default-model";
const SERVER_TOAST: &str = "default-model-server";

#[derive(Default, Deserialize, Serialize)]
struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pushed: Option<String>,
}

#[derive(Default)]
pub struct State {
    saved: Saved,
    path: Option<PathBuf>,
    sync: Option<Receiver<Result<Synced, String>>>,
    again: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Settings,
    Config,
    Automatic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Synced {
    Holds(Option<String>),
    Untouched,
    Unsupported,
}

impl State {
    pub fn load() -> Self {
        crate::paths::state_dir().map_or_else(Self::default, |dir| Self::open(dir.join(STATE_FILE)))
    }

    pub(crate) fn open(path: PathBuf) -> Self {
        let saved = std::fs::read_to_string(&path).ok().and_then(|body| toml::from_str(&body).ok()).unwrap_or_default();
        Self { saved, path: Some(path), ..Self::default() }
    }

    pub(crate) fn read_only(mut self) -> Self {
        self.path = None;
        self
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        let body = toml::to_string_pretty(&self.saved).map_err(|error| error.to_string())?;
        crate::paths::write_private(path, &body).map_err(|error| error.to_string())
    }

    pub(crate) fn choice(&self) -> Option<&str> {
        self.saved.choice.as_deref().map(str::trim)
    }

    pub(crate) fn set_choice(&mut self, choice: Option<String>) -> Result<(), String> {
        self.saved.choice = choice;
        self.save()
    }

    pub(crate) fn effective<'a>(&'a self, cfg: &'a Config) -> Option<&'a str> {
        let raw = match self.choice() {
            Some(choice) => Some(choice),
            None => configured(cfg),
        };
        raw.filter(|raw| !raw.is_empty())
    }

    pub(crate) fn source(&self, cfg: &Config) -> Source {
        match self.choice() {
            Some("") => Source::Automatic,
            Some(_) => Source::Settings,
            None if configured(cfg).is_some() => Source::Config,
            None => Source::Automatic,
        }
    }
}

pub(crate) fn configured(cfg: &Config) -> Option<&str> {
    cfg.default_model.as_deref().map(str::trim).filter(|raw| !raw.is_empty())
}

pub(crate) fn parse(raw: &str) -> Option<ModelRef> {
    let (provider, rest) = raw.trim().split_once('/')?;
    let (id, variant) = match rest.split_once('#') {
        Some((id, variant)) if !variant.is_empty() && !variant.contains('#') => (id, variant),
        Some(_) => return None,
        None => (rest, ""),
    };
    (!provider.is_empty() && !provider.contains('#') && !id.is_empty()).then(|| ModelRef {
        provider: provider.to_owned(),
        id: id.to_owned(),
        variant: variant.to_owned(),
    })
}

fn offers_variant(s: &App, model: &ModelRef) -> bool {
    model.variant.is_empty()
        || s.pickers
            .catalog
            .models
            .find_ref(&model.provider, &model.id)
            .is_some_and(|found| found.variants.iter().any(|variant| variant.as_str() == model.variant))
}

pub(crate) fn preferred(s: &App) -> Option<ModelRef> {
    let mut model = parse(s.default_model.effective(&s.cfg)?)?;
    if s.pickers.catalog.models.is_empty() {
        return Some(model);
    }
    if !s.pickers.is_model_available(&model) {
        return None;
    }
    if !offers_variant(s, &model) {
        model.variant.clear();
    }
    Some(model)
}

pub(crate) fn with_variant(s: &App, pick: Selection) -> Selection {
    if pick.effort == Effort::Inherited
        && !pick.model.id.is_empty()
        && !s.pickers.catalog.agent_models.contains_key(&pick.agent)
        && let Some(default) = preferred(s)
        && !default.variant.is_empty()
        && default.provider == pick.model.provider
        && default.id == pick.model.id
    {
        let model = ModelRef { variant: default.variant, ..pick.model };
        return Selection { model, effort: Effort::Chosen, ..pick };
    }
    s.pickers.resolve_selection(pick)
}

pub(crate) fn problem(s: &App, raw: &str) -> Option<String> {
    let Some(model) = parse(raw) else {
        return Some(format!("\"{raw}\" isn't a providerID/modelID reference, so new sessions use another model."));
    };
    if s.pickers.catalog.models.is_empty() {
        return None;
    }
    if !s.pickers.is_model_available(&model) {
        return Some(format!("{raw} isn't available on this server, so new sessions use another model."));
    }
    (!offers_variant(s, &model))
        .then(|| format!("{} has no \"{}\" variant, so new sessions use its default effort.", model.id, model.variant))
}

fn check(s: &mut App) {
    match s.default_model.effective(&s.cfg).and_then(|raw| problem(s, raw)) {
        Some(problem) => {
            let title = match s.default_model.source(&s.cfg) {
                Source::Config => "The default model in cubby's config is unavailable",
                _ => "The default model in Settings is unavailable",
            };
            s.hold(UNAVAILABLE_TOAST, title, problem);
        }
        None => {
            s.release(UNAVAILABLE_TOAST);
        }
    }
}

pub(crate) fn syncs(s: &App) -> bool {
    s.cfg.server.is_some() || s.remote.selected().is_none_or(|paired| crate::remote::loopback(&paired.url))
}

fn sync(s: &mut App) {
    let Some(server) = s.server().filter(|_| syncs(s)) else { return };
    if s.default_model.sync.is_some() {
        s.default_model.again = true;
        return;
    }
    let wanted = s.default_model.effective(&s.cfg).filter(|raw| parse(raw).is_some()).map(str::to_owned);
    let pushed = s.default_model.saved.pushed.clone();
    let clear = s.default_model.choice() == Some("");
    s.default_model.sync = Some(crate::ui::background("cubby-default-model", s.waker.clone(), async move {
        push(&server, wanted, pushed, clear).await.map_err(|error| error.to_string())
    }));
}

fn server_value(response: &Value) -> Option<String> {
    response
        .get("data")
        .unwrap_or(response)
        .as_array()?
        .iter()
        .rev()
        .find_map(|entry| entry["info"]["experimental"][SERVER_KEY].as_str())
        .map(str::to_owned)
}

async fn push(server: &Server, wanted: Option<String>, pushed: Option<String>, clear: bool) -> Result<Synced, WireError> {
    let current = server_value(&server.get(CONFIG_PATH).await?);
    let value = match &wanted {
        Some(model) if current.as_ref() == Some(model) => return Ok(Synced::Holds(wanted)),
        Some(model) => Value::String(model.clone()),
        None if current.is_some() && (clear || current == pushed) => Value::Null,
        None => return Ok(Synced::Untouched),
    };
    if !server.get(SPEC_PATH).await?.to_string().contains(SERVER_KEY) {
        return Ok(Synced::Unsupported);
    }
    server.write("PATCH", UPDATE_PATH, Some(json!({ "experimental": { SERVER_KEY: value } }))).await?;
    Ok(Synced::Holds(wanted))
}

pub(crate) fn catalog_landed(s: &mut App) {
    check(s);
    sync(s);
}

pub(crate) fn choose(s: &mut App, choice: Option<String>) -> Result<(), String> {
    s.default_model.set_choice(choice)?;
    check(s);
    sync(s);
    Ok(())
}

pub fn poll(s: &mut App) -> bool {
    let Some(rx) = &s.default_model.sync else { return false };
    let result = match rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return false,
        Err(TryRecvError::Disconnected) => Err("The request stopped.".into()),
    };
    s.default_model.sync = None;
    match result {
        Ok(Synced::Holds(value)) => {
            s.release(SERVER_TOAST);
            if s.default_model.saved.pushed != value {
                s.default_model.saved.pushed = value;
                if let Err(error) = s.default_model.save() {
                    eprintln!("cubby: default model: couldn't save: {error}");
                }
            }
        }
        Ok(Synced::Untouched) => {
            s.release(SERVER_TOAST);
        }
        Ok(Synced::Unsupported) => {
            s.hold(
                SERVER_TOAST,
                "This OpenCode server can't store a default model",
                "Sessions created by the session.create tool keep the caller's model. Restart the server with Cubby's OpenCode build.",
            );
        }
        Err(error) => {
            s.hold(SERVER_TOAST, "Couldn't send the default model to OpenCode", error);
        }
    }
    if std::mem::take(&mut s.default_model.again) {
        sync(s);
    }
    true
}

#[cfg(test)]
mod tests;
