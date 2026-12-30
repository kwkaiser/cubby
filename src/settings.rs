use std::sync::mpsc::{Receiver, TryRecvError};

use opencode_kit::client::Server;
use opencode_ui::widgets::{BODY, BODY_MED, LABEL};
use rune::{Cursor, El, Key, KeyEvent, Tx, Waker, col, el, icon, row, secret_input, text};
use rune_kit::{Select, SelectOption, SelectState};
use rune_theme_opencode::icons::CLOSE;
use session_view::palette::Pal;

use crate::app::App;
use crate::autotag::{self, ModelKind, ModelOption};
use crate::voice_call::{self, Mode, Setup as VoiceForm};
use crate::voice_options;

const SECTION_VOICE_KEY: &str = "settings-section-voice";
const SECTION_TAGGING_KEY: &str = "settings-section-tagging";
const CLOSE_KEY: &str = "settings-close";
const PROVIDER_PICKER_KEY: &str = "tagging-provider";
const PROVIDER_TRIGGER: &str = "tagging-provider-trigger";
const MODEL_PICKER_KEY: &str = "tagging-model";
const MODEL_TRIGGER: &str = "tagging-model-trigger";
const AUTO_PROVIDER: &str = "automatic";
const SAVE_TAGGING: &str = "tagging-save";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Voice,
    Tagging,
}

struct TaggingForm {
    provider: String,
    model: String,
    provider_picker: SelectState,
    model_picker: SelectState,
    error: Option<String>,
}

impl TaggingForm {
    fn from_model(model: Option<&str>) -> Self {
        let (provider, model) = model.and_then(parse_model).unwrap_or_default();
        Self {
            provider,
            model,
            provider_picker: SelectState::new(),
            model_picker: SelectState::new(),
            error: None,
        }
    }

    fn choose_provider(&mut self, choice: &str, models: &[ModelOption]) {
        self.error = None;
        if choice == AUTO_PROVIDER || choice.trim().is_empty() {
            self.provider.clear();
            self.model.clear();
            return;
        }
        self.provider = choice.to_owned();
        self.model = default_model_for(models, &self.provider).map(|model| model.id.clone()).unwrap_or_default();
    }

    fn choose_model(&mut self, id: &str) {
        let id = id.trim();
        if !id.is_empty() {
            self.model = id.to_owned();
            self.error = None;
        }
    }

    fn fill_model(&mut self, models: &[ModelOption]) {
        if !self.provider.is_empty() && self.model.trim().is_empty() {
            self.model = default_model_for(models, &self.provider).map(|model| model.id.clone()).unwrap_or_default();
        }
    }

    fn selection(&self) -> Result<Option<String>, String> {
        if self.provider.trim().is_empty() {
            return Ok(None);
        }
        if self.model.trim().is_empty() {
            return Err(format!("Choose a model for {}.", self.provider));
        }
        Ok(Some(format!("{}/{}", self.provider.trim(), self.model.trim())))
    }
}

fn parse_model(raw: &str) -> Option<(String, String)> {
    let (provider, rest) = raw.trim().split_once('/')?;
    let provider = provider.trim();
    let model = rest.trim();
    (!provider.is_empty() && !model.is_empty()).then(|| (provider.to_owned(), model.to_owned()))
}

fn default_model_for<'a>(models: &'a [ModelOption], provider: &str) -> Option<&'a ModelOption> {
    models
        .iter()
        .find(|model| model.provider == provider && model.kind == ModelKind::Decision)
        .or_else(|| models.iter().find(|model| model.provider == provider && model.kind == ModelKind::Chat))
}

fn model_key(id: &str) -> &str {
    id.split_once('#').map_or(id, |(id, _)| id)
}

struct Page {
    section: Section,
    voice: VoiceForm,
    tagging: TaggingForm,
}

impl Page {
    fn picker_open(&self) -> bool {
        self.voice.picker_open() || self.tagging.provider_picker.is_open() || self.tagging.model_picker.is_open()
    }
}

#[derive(Default)]
pub struct State {
    page: Option<Page>,
    models: Vec<ModelOption>,
    loading: bool,
    load_error: Option<String>,
    fetch: Option<Receiver<Result<Vec<ModelOption>, String>>>,
}

impl State {
    pub fn page_open(&self) -> bool {
        self.page.is_some()
    }

    fn refresh_models(&mut self, server: Option<Server>, waker: Option<Waker>) {
        let Some(server) = server else {
            self.loading = false;
            self.fetch = None;
            self.load_error = if self.models.is_empty() {
                Some("Connect to OpenCode to load available models.".into())
            } else {
                None
            };
            return;
        };
        self.loading = true;
        self.load_error = None;
        self.fetch = Some(crate::ui::background("cubby-settings-models", waker, async move {
            autotag::fetch_model_options(&server).await
        }));
    }
}

pub fn open(s: &mut App, tx: &mut Tx) {
    let voice = match voice_call::Settings::load() {
        Ok(settings) => {
            let mut form = VoiceForm { aws_profiles: crate::voice_bedrock::profiles(), ..VoiceForm::new(settings, Mode::Settings) };
            form.refresh_input_devices();
            form
        }
        Err(error) => {
            s.fail("Settings unavailable", error);
            tx.instant();
            return;
        }
    };
    let tagging = TaggingForm::from_model(s.cfg.auto_tags.model.as_deref());
    s.edit.focused = false;
    s.settings.page = Some(Page { section: Section::Voice, voice, tagging });
    let server = s.server();
    let waker = s.waker.clone();
    s.settings.refresh_models(server, waker);
    voice_call::refresh_models(s);
    focus_page(s, voice_call::MODEL_TRIGGER, tx);
    tx.animated();
}

fn close(s: &mut App, tx: &mut Tx) {
    s.settings.page = None;
    s.settings.fetch = None;
    s.settings.loading = false;
    s.focus_prompt(tx);
    tx.animated();
}

fn submit_voice(s: &mut App, tx: &mut Tx) {
    let settings = match &s.settings.page {
        Some(page) => page.voice.settings(),
        None => return,
    };
    match settings.and_then(|settings| voice_call::save_voice_settings(s, &settings)) {
        Ok(()) => close(s, tx),
        Err(error) => {
            if let Some(page) = &mut s.settings.page {
                page.voice.error = Some(error);
            }
            tx.instant();
        }
    }
}

fn submit_tagging(s: &mut App, tx: &mut Tx) {
    let selection = match &s.settings.page {
        Some(page) => page.tagging.selection(),
        None => return,
    };
    match selection {
        Ok(model) => {
            s.auto_tags.set_model(&mut s.cfg.auto_tags, model);
            close(s, tx);
        }
        Err(error) => {
            if let Some(page) = &mut s.settings.page {
                page.tagging.error = Some(error);
            }
            tx.instant();
        }
    }
}

fn switch_section(s: &mut App, section: Section, tx: &mut Tx) {
    if let Some(page) = &mut s.settings.page {
        page.section = section;
    }
    let target = match section {
        Section::Voice => voice_call::MODEL_TRIGGER,
        Section::Tagging => PROVIDER_TRIGGER,
    };
    focus_page(s, target, tx);
}

fn focus_page(s: &mut App, target: &str, tx: &mut Tx) {
    if let Some(page) = &mut s.settings.page {
        page.voice.key.set_focused(target == voice_call::KEY_FIELD);
    }
    tx.focus(target, tx.focus_visible());
    tx.instant();
}

fn focus_order(page: &Page) -> Vec<&'static str> {
    let mut keys = vec![SECTION_VOICE_KEY, SECTION_TAGGING_KEY];
    match page.section {
        Section::Voice => {
            keys.extend_from_slice(page.voice.fields());
        }
        Section::Tagging => {
            keys.push(PROVIDER_TRIGGER);
            if !page.tagging.provider.is_empty() {
                keys.push(MODEL_TRIGGER);
            }
        }
    }
    keys
}

pub fn key_capture(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(page) = &s.settings.page else { return false };
    if page.picker_open() {
        return false;
    }
    match ev.key {
        Key::Escape => close(s, tx),
        Key::Enter => {
            let focused = tx.focused().map(str::to_owned);
            match focused.as_deref() {
                Some(SECTION_VOICE_KEY) => switch_section(s, Section::Voice, tx),
                Some(SECTION_TAGGING_KEY) => switch_section(s, Section::Tagging, tx),
                Some(key) if is_picker_trigger(key) => return false,
                _ => match page.section {
                    Section::Voice => submit_voice(s, tx),
                    Section::Tagging => submit_tagging(s, tx),
                },
            }
        }
        Key::Tab if !ev.mods.ctrl && !ev.mods.alt && !ev.mods.cmd => {
            let order = focus_order(page);
            let current = tx.focused();
            let at = current.and_then(|key| order.iter().position(|candidate| *candidate == key));
            let next = if ev.mods.shift {
                at.map(|index| if index == 0 { order.len() - 1 } else { index - 1 }).unwrap_or(order.len() - 1)
            } else {
                at.map(|index| (index + 1) % order.len()).unwrap_or(0)
            };
            focus_page(s, order[next], tx);
        }
        _ => return false,
    }
    true
}

fn is_picker_trigger(key: &str) -> bool {
    voice_call::PICKER_TRIGGERS.contains(&key) || matches!(key, PROVIDER_TRIGGER | MODEL_TRIGGER)
}

pub fn poll(s: &mut App) -> bool {
    let Some(result) = (match &s.settings.fetch {
        Some(rx) => match rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("The model list request stopped.".into())),
        },
        None => None,
    }) else {
        return false;
    };
    s.settings.fetch = None;
    s.settings.loading = false;
    match result {
        Ok(models) => {
            s.settings.models = models;
            s.settings.load_error = None;
            let State { page, models, .. } = &mut s.settings;
            if let Some(page) = page {
                page.tagging.fill_model(models);
            }
        }
        Err(error) => {
            s.settings.load_error = Some(error);
        }
    }
    true
}

fn nav_item(p: &Pal, key: &'static str, label: &'static str, section: Section, active: bool) -> El {
    row()
        .key(key)
        .role("tab")
        .label(label)
        .checked(active)
        .focusable(true)
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.row_active } else { p.bg_deep })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut App, tx: &mut Tx| switch_section(s, section, tx))
        .child(text(label).font(LABEL).color(if active { p.text } else { p.muted }))
}

fn button(p: &Pal, key: &'static str, label: &'static str, action: fn(&mut App, &mut Tx)) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .px(10.0)
        .h(28.0)
        .center_y()
        .radius(6.0)
        .fill(p.row_active)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(action)
        .child(text(label).font(LABEL).color(p.text))
}

fn close_button(p: &Pal) -> El {
    row()
        .key(CLOSE_KEY)
        .role("button")
        .label("Close settings")
        .focusable(true)
        .size(26.0, 26.0)
        .center()
        .radius(6.0)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(close)
        .child(icon(&CLOSE, 14.0).color(p.icon))
}

fn field(p: &Pal, child: El) -> El {
    row().w_full().h(32.0).px(8.0).center_y().radius(8.0).fill(p.search_bg).child(child)
}

fn field_label(p: &Pal, label: &str) -> El {
    text(label).font(LABEL).color(p.text)
}

fn voice_section(s: &App, p: &Pal, page: &Page, layers: &mut Vec<El>) -> El {
    let k = opencode_ui::palette::kit(p);
    let form = &page.voice;
    let models = &s.voice_call.models;
    let model = voice_options::model_select_with(
        voice_call::MODEL_PICKER_KEY,
        &form.model,
        form.provider.as_deref(),
        models,
    )
    .open_state(&form.model_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.model_picker)
    .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
        let models = s.voice_call.models.clone();
        if let Some(page) = &mut s.settings.page {
            page.voice.choose_option(id, &models);
        }
        let hide_key = s.settings.page.as_ref().is_some_and(|page| page.voice.provider.is_some());
        if hide_key && tx.focused() == Some(voice_call::KEY_FIELD) {
            focus_page(s, voice_call::MODEL_TRIGGER, tx);
        }
        tx.instant();
    })
    .focus_highlight(true)
    .build(&k, layers)
    .grow(1.0)
    .shrink()
    .min_w(0.0);
    let voice = voice_options::voice_select(voice_call::VOICE_PICKER_KEY, &form.voice, form.nova())
        .open_state(&form.voice_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.voice_picker)
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            if let Some(page) = &mut s.settings.page {
                page.voice.choose_voice(id);
            }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layers)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let microphone = voice_options::microphone_select(
        voice_call::MICROPHONE_PICKER_KEY,
        &form.input_devices,
        form.input_default.as_deref(),
        form.microphone.as_deref(),
        form.microphone_name.as_deref(),
    )
    .open_state(&form.microphone_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.microphone_picker)
    .on_toggle_tx(|s: &mut App, tx: &mut Tx| {
        if let Some(page) = &mut s.settings.page
            && page.voice.refresh_input_devices()
        {
            tx.instant();
        }
    })
    .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
        if let Some(page) = &mut s.settings.page {
            page.voice.choose_microphone(id);
        }
        tx.instant();
    })
    .focus_highlight(true)
    .build(&k, layers)
    .grow(1.0)
    .shrink()
    .min_w(0.0);
    let microphone_status = voice_options::microphone_status(
        &form.input_devices,
        form.input_default.as_deref(),
        form.microphone.as_deref(),
        form.microphone_name.as_deref(),
    );
    let barge_in = voice_options::barge_in_select(voice_call::BARGE_IN_PICKER_KEY, form.barge_in)
        .open_state(&form.barge_in_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.barge_in_picker)
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            if let Some(page) = &mut s.settings.page {
                page.voice.barge_in = voice_options::barge_in_choice(id);
            }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layers)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let mut body = col()
        .key("settings-voice")
        .w_full()
        .gap(10.0)
        .child(text("Voice").font(opencode_ui::dialog::TITLE).color(p.text))
        .child(
            text("Realtime voice calls and their model, voice and credentials.")
                .font(LABEL)
                .color(p.muted)
                .wrap(),
        )
        .child(field_label(p, "Model"))
        .child(field(p, model))
        .child(field_label(p, "Voice"))
        .child(field(p, voice))
        .child(field_label(p, "Microphone"))
        .child(field(p, microphone))
        .child(
            text(microphone_status)
                .key("voice-microphone-status")
                .font(LABEL)
                .color(p.faint)
                .wrap(),
        )
        .child(field_label(p, "Interruptions"))
        .child(field(p, barge_in));
    if form.nova().is_some() {
        let profile = voice_options::aws_profile_select(voice_call::PROFILE_PICKER_KEY, &form.aws_profiles, form.aws.profile.as_deref())
            .open_state(&form.profile_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.profile_picker)
            .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
                if let Some(page) = &mut s.settings.page {
                    page.voice.aws.profile = voice_options::aws_profile_choice(id);
                }
                tx.instant();
            })
            .focus_highlight(true)
            .build(&k, layers)
            .grow(1.0)
            .shrink()
            .min_w(0.0);
        let region = voice_options::aws_region_select(voice_call::REGION_PICKER_KEY, form.aws.region.as_deref())
            .open_state(&form.region_picker, |s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.region_picker)
            .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
                if let Some(page) = &mut s.settings.page {
                    page.voice.aws.region = voice_options::aws_region_choice(id);
                }
                tx.instant();
            })
            .focus_highlight(true)
            .build(&k, layers)
            .grow(1.0)
            .shrink()
            .min_w(0.0);
        body = body
            .child(field_label(p, "AWS profile"))
            .child(field(p, profile))
            .child(field_label(p, "AWS region"))
            .child(field(p, region))
            .child(text(voice_call::AWS_HINT).font(LABEL).color(p.faint).wrap());
    } else if form.provider.is_some() {
        body = body.child(
            text("Uses the configured provider's credentials from OpenCode.")
                .font(LABEL)
                .color(p.faint)
                .wrap(),
        );
    } else {
        let placeholder = if form.saved.api_key.is_empty() { "OpenAI API key" } else { "Saved key — leave blank to keep" };
        let key = secret_input(&form.key, BODY)
            .key(voice_call::KEY_FIELD)
            .single_line()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .label("OpenAI API key")
            .placeholder(placeholder, p.faint)
            .color(p.text)
            .caret(p.text, p.selection)
            .selection_style(p.field_selection)
            .on_secret_edit(|s: &mut App| &mut s.settings.page.as_mut().expect("settings").voice.key);
        body = body
            .child(field_label(p, "OpenAI API key"))
            .child(field(p, key));
    }
    let note = if s.voice_call.active() {
        "Voice, microphone and interruption changes apply to the active call. Model and credentials changes apply to the next call."
    } else {
        "Voice call settings are saved for new calls."
    };
    body = body.child(text(note).font(LABEL).color(p.faint).wrap());
    if let Some(error) = &form.error {
        body = body.child(text(error.clone()).font(LABEL).color(p.danger).wrap());
    }
    body.child(
        row()
            .gap(8.0)
            .child(button(p, "voice-cancel", "Cancel", close))
            .child(button(p, "voice-save", "Save", submit_voice)),
    )
}

fn provider_options(s: &App, page: &Page) -> Vec<SelectOption> {
    let models = &s.settings.models;
    let mut ids: Vec<String> = Vec::new();
    if !page.tagging.provider.is_empty() {
        ids.push(page.tagging.provider.clone());
    }
    for id in s.pickers.catalog.provider_order.iter() {
        if !ids.contains(id) && models.iter().any(|model| model.provider == *id) {
            ids.push(id.clone());
        }
    }
    for model in models {
        if !ids.contains(&model.provider) {
            ids.push(model.provider.clone());
        }
    }
    let mut options = vec![SelectOption::new(AUTO_PROVIDER, "Automatic")
        .detail("Decision model when available, otherwise a chat model")];
    for id in ids {
        let title = s.provider_title(&id);
        let mut option = SelectOption::new(id.clone(), title.clone());
        if title != id {
            option = option.detail(id);
        }
        options.push(option);
    }
    options
}

fn model_options(models: &[ModelOption], provider: &str, current: &str) -> Vec<SelectOption> {
    let mut rows: Vec<&ModelOption> = models.iter().filter(|model| model.provider == provider).collect();
    rows.sort_by(|left, right| {
        let rank = |kind: ModelKind| match kind {
            ModelKind::Decision => 0,
            ModelKind::Chat => 1,
        };
        (rank(left.kind), left.name.to_lowercase(), &left.id)
            .cmp(&(rank(right.kind), right.name.to_lowercase(), &right.id))
    });
    let mut options: Vec<SelectOption> = rows
        .into_iter()
        .map(|model| {
            let detail = match model.kind {
                ModelKind::Decision => "Answers predicate questions with probabilities",
                ModelKind::Chat => "Asked to reply with matching tags",
            };
            SelectOption::new(model.id.clone(), model.name.clone())
                .group(model.kind.label().to_owned())
                .detail(detail)
        })
        .collect();
    let current = current.trim();
    if !current.is_empty() && !options.iter().any(|option| option.id() == current) {
        options.push(SelectOption::new(current, format!("{current} (saved)")).group("Saved".to_owned()));
    }
    options
}

fn tagging_section(s: &App, p: &Pal, page: &Page, layers: &mut Vec<El>) -> El {
    let k = opencode_ui::palette::kit(p);
    let form = &page.tagging;
    let provider_options = provider_options(s, page);
    let current_provider = if form.provider.is_empty() { AUTO_PROVIDER } else { form.provider.as_str() };
    let provider = Select::options(PROVIDER_PICKER_KEY, provider_options)
        .label("Tagging provider")
        .placeholder("Tagging provider")
        .current(Some(current_provider))
        .max_height(320.0)
        .open_state(&form.provider_picker, |s: &mut App| {
            &mut s.settings.page.as_mut().expect("settings").tagging.provider_picker
        })
        .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
            let models = s.settings.models.clone();
            if let Some(page) = &mut s.settings.page {
                page.tagging.choose_provider(id, &models);
            }
            tx.instant();
        })
        .focus_highlight(true)
        .build(&k, layers)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let mut body = col()
        .key("settings-tagging")
        .w_full()
        .gap(10.0)
        .child(text("Tagging").font(opencode_ui::dialog::TITLE).color(p.text))
        .child(
            text("New sessions are tagged from their first messages in the background. Choose the provider and model that does the tagging.")
                .font(LABEL)
                .color(p.muted)
                .wrap(),
        )
        .child(field_label(p, "Provider"))
        .child(field(p, provider));
    if form.provider.is_empty() {
        body = body
            .child(field_label(p, "Model"))
            .child(field(
                p,
                text("Automatic")
                    .key("settings-tagging-auto-model")
                    .font(BODY)
                    .color(p.muted),
            ))
            .child(
                text("Uses the first available decision model, preferring the session's provider. If no decision model exists, a chat model is used.")
                    .font(LABEL)
                    .color(p.faint)
                    .wrap(),
            );
    } else {
        let options = model_options(&s.settings.models, &form.provider, &form.model);
        let model = Select::options(MODEL_PICKER_KEY, options)
            .label("Tagging model")
            .placeholder(if s.settings.loading { "Loading models…" } else { "Choose a model" })
            .current(Some(form.model.as_str()))
            .max_height(360.0)
            .open_state(&form.model_picker, |s: &mut App| {
                &mut s.settings.page.as_mut().expect("settings").tagging.model_picker
            })
            .on_choose(|s: &mut App, id: &str, tx: &mut Tx| {
                if let Some(page) = &mut s.settings.page {
                    page.tagging.choose_model(id);
                }
                tx.instant();
            })
            .focus_highlight(true)
            .build(&k, layers)
            .grow(1.0)
            .shrink()
            .min_w(0.0);
        body = body.child(field_label(p, "Model")).child(field(p, model));
        if let Some(model) = s
            .settings
            .models
            .iter()
            .find(|model| model.provider == form.provider && model.id == model_key(&form.model))
        {
            let detail = match model.kind {
                ModelKind::Decision => "Decision model: answers predicate questions with probabilities.",
                ModelKind::Chat => "Chat model: asked to reply with a JSON list of matching tags.",
            };
            body = body.child(text(detail).font(LABEL).color(p.faint).wrap());
        }
    }
    if s.settings.loading && s.settings.models.is_empty() {
        body = body.child(text("Loading models…").key("settings-models-loading").font(LABEL).color(p.faint));
    }
    if let Some(error) = &s.settings.load_error {
        body = body.child(text(error.clone()).key("settings-models-error").font(LABEL).color(p.danger).wrap());
    }
    if let Some(error) = &form.error {
        body = body.child(text(error.clone()).font(LABEL).color(p.danger).wrap());
    }
    body = body.child(
        text("Saved for future tagging runs, including queued sessions.")
            .font(LABEL)
            .color(p.faint)
            .wrap(),
    );
    body.child(
        row()
            .gap(8.0)
            .child(button(p, "tagging-cancel", "Cancel", close))
            .child(button(p, SAVE_TAGGING, "Save", submit_tagging)),
    )
}

fn page_el(s: &App, p: &Pal, page: &Page, titlebar_inset: f32, layers: &mut Vec<El>) -> El {
    let nav = col()
        .key("settings-nav")
        .w(200.0)
        .h_full()
        .px(8.0)
        .py(12.0)
        .gap(2.0)
        .fill(p.bg_deep)
        .child(nav_item(p, SECTION_VOICE_KEY, "Voice", Section::Voice, page.section == Section::Voice))
        .child(nav_item(p, SECTION_TAGGING_KEY, "Tagging", Section::Tagging, page.section == Section::Tagging));
    let body = match page.section {
        Section::Voice => voice_section(s, p, page, layers),
        Section::Tagging => tagging_section(s, p, page, layers),
    };
    let content = col()
        .key("settings-content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .px(32.0)
        .py(24.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .child(col().w_full().max_w(620.0).gap(16.0).child(body));
    col()
        .key("settings-page")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(p.bg_base)
        .child(
            row()
                .key("settings-header")
                .w_full()
                .h(44.0)
                .pl(16.0 + titlebar_inset)
                .pr(12.0)
                .center_y()
                .gap(8.0)
                .child(text("Settings").font(BODY_MED).color(p.text))
                .child(el().grow(1.0))
                .child(close_button(p)),
        )
        .child(
            row()
                .key("settings-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(nav)
                .child(content),
        )
}

pub fn overlays(s: &App, p: &Pal, titlebar_inset: f32) -> Vec<El> {
    let Some(page) = &s.settings.page else { return Vec::new() };
    let mut layers = Vec::new();
    let root = page_el(s, p, page, titlebar_inset, &mut layers);
    let mut out = vec![root];
    out.extend(layers);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AutoTags, Config};

    fn has_key(el: &El, key: &str) -> bool {
        el.key_ref() == Some(key) || el.children.iter().any(|child| has_key(child, key))
    }

    fn open_page(s: &mut App, tx: &mut Tx) {
        let voice = VoiceForm::new(voice_call::Settings::default(), Mode::Settings);
        let tagging = TaggingForm::from_model(s.cfg.auto_tags.model.as_deref());
        s.settings.page = Some(Page { section: Section::Voice, voice, tagging });
        focus_page(s, voice_call::MODEL_TRIGGER, tx);
    }

    #[test]
    fn full_page_has_voice_and_tagging_sections() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        open_page(&mut s, &mut tx);
        let p = session_view::palette::pal(true);
        let layers = overlays(&s, &p, 0.0);
        let root = layers.first().expect("page");
        assert!(has_key(root, "settings-page"));
        assert!(has_key(root, SECTION_VOICE_KEY));
        assert!(has_key(root, SECTION_TAGGING_KEY));
        for key in [
            voice_call::MODEL_TRIGGER,
            voice_call::VOICE_TRIGGER,
            voice_call::MICROPHONE_TRIGGER,
            voice_call::BARGE_IN_TRIGGER,
            voice_call::KEY_FIELD,
            "voice-save",
        ] {
            assert!(has_key(root, key), "missing {key}");
        }
        assert!(!has_key(root, "tagging-save"));
        switch_section(&mut s, Section::Tagging, &mut tx);
        let layers = overlays(&s, &p, 0.0);
        let root = layers.first().expect("page");
        assert!(has_key(root, PROVIDER_TRIGGER));
        assert!(has_key(root, SAVE_TAGGING));
        assert!(!has_key(root, "voice-save"));
    }

    #[test]
    fn escape_closes_and_enter_saves_tagging_selection() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.cfg.auto_tags = AutoTags { model: Some("openrouter/decision".into()), ..Config::default().auto_tags };
        open_page(&mut s, &mut tx);
        switch_section(&mut s, Section::Tagging, &mut tx);
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Escape, mods: rune::Mods::NONE }, &mut tx));
        assert!(!s.settings.page_open());
        open_page(&mut s, &mut tx);
        switch_section(&mut s, Section::Tagging, &mut tx);
        assert!(key_capture(&mut s, &KeyEvent { key: Key::Enter, mods: rune::Mods::NONE }, &mut tx));
        assert!(!s.settings.page_open());
        assert_eq!(s.cfg.auto_tags.model.as_deref(), Some("openrouter/decision"));
    }

    #[test]
    fn bedrock_voice_page_shows_aws_fields_in_tab_order() {
        let mut s = crate::testing::app();
        open_page(&mut s, &mut Tx::default());
        let settings = voice_call::Settings { provider: Some("amazon-bedrock".into()), model: "amazon.nova-2-5-sonic".into(), ..Default::default() };
        s.settings.page.as_mut().unwrap().voice = VoiceForm::new(settings, Mode::Settings);
        let expected = [
            SECTION_VOICE_KEY, SECTION_TAGGING_KEY, voice_call::MODEL_TRIGGER, voice_call::VOICE_TRIGGER,
            voice_call::MICROPHONE_TRIGGER, voice_call::BARGE_IN_TRIGGER, voice_call::PROFILE_TRIGGER, voice_call::REGION_TRIGGER,
        ];
        assert_eq!(focus_order(s.settings.page.as_ref().unwrap()), expected);
        let layers = overlays(&s, &session_view::palette::pal(true), 0.0);
        for key in expected {
            assert!(has_key(layers.first().unwrap(), key), "missing {key}");
            assert!(key.starts_with("settings-section") || is_picker_trigger(key));
        }
        assert!(!has_key(layers.first().unwrap(), voice_call::KEY_FIELD));
    }

    #[test]
    fn tab_order_covers_sections_and_visible_fields() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.cfg.auto_tags.model = None;
        open_page(&mut s, &mut tx);
        let page = s.settings.page.as_ref().expect("page");
        assert_eq!(
            focus_order(page),
            vec![
                SECTION_VOICE_KEY,
                SECTION_TAGGING_KEY,
                voice_call::MODEL_TRIGGER,
                voice_call::VOICE_TRIGGER,
                voice_call::MICROPHONE_TRIGGER,
                voice_call::BARGE_IN_TRIGGER,
                voice_call::KEY_FIELD,
            ]
        );
        s.settings.page.as_mut().unwrap().voice.provider = Some("xai".into());
        assert_eq!(
            focus_order(s.settings.page.as_ref().unwrap()),
            vec![
                SECTION_VOICE_KEY,
                SECTION_TAGGING_KEY,
                voice_call::MODEL_TRIGGER,
                voice_call::VOICE_TRIGGER,
                voice_call::MICROPHONE_TRIGGER,
                voice_call::BARGE_IN_TRIGGER,
            ]
        );
        switch_section(&mut s, Section::Tagging, &mut tx);
        assert_eq!(s.settings.page.as_ref().unwrap().section, Section::Tagging);
        assert_eq!(
            focus_order(s.settings.page.as_ref().unwrap()),
            vec![SECTION_VOICE_KEY, SECTION_TAGGING_KEY, PROVIDER_TRIGGER]
        );
        s.settings.page.as_mut().unwrap().tagging.provider = "amazon-bedrock".into();
        assert_eq!(
            focus_order(s.settings.page.as_ref().unwrap()),
            vec![SECTION_VOICE_KEY, SECTION_TAGGING_KEY, PROVIDER_TRIGGER, MODEL_TRIGGER]
        );
    }

    #[test]
    fn tagging_selection_round_trips_through_state_and_config() {
        let dir = crate::testing::temp_dir("tagging-settings");
        let path = dir.join("auto_tags.toml");
        let open = || autotag::State::open(path.clone());
        let mut state = open();
        let mut cfg = Config::default().auto_tags;
        state.set_model(&mut cfg, Some("amazon-bedrock/anthropic.claude-haiku".into()));
        assert_eq!(cfg.model.as_deref(), Some("amazon-bedrock/anthropic.claude-haiku"));
        let mut cfg = Config::default().auto_tags;
        cfg.model = Some("openrouter/decision".into());
        open().apply_saved_model(&mut cfg);
        assert_eq!(cfg.model.as_deref(), Some("amazon-bedrock/anthropic.claude-haiku"));
        state.set_model(&mut cfg, None);
        assert_eq!(cfg.model, None);
        let mut cfg = Config::default().auto_tags;
        cfg.model = Some("openrouter/decision".into());
        open().apply_saved_model(&mut cfg);
        assert_eq!(cfg.model, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn provider_and_model_pickers_preserve_saved_model_and_offer_both_kinds() {
        let mut s = crate::testing::app();
        let mut tx = Tx::default();
        s.cfg.auto_tags.model = Some("amazon-bedrock/anthropic.claude-haiku".into());
        open_page(&mut s, &mut tx);
        s.settings.models = vec![
            ModelOption { provider: "amazon-bedrock".into(), id: "anthropic.claude-haiku".into(), name: "Claude Haiku".into(), kind: ModelKind::Chat },
            ModelOption { provider: "amazon-bedrock".into(), id: "bedrock-decider".into(), name: "Bedrock Decider".into(), kind: ModelKind::Decision },
        ];
        switch_section(&mut s, Section::Tagging, &mut tx);
        let p = session_view::palette::pal(true);
        let layers = overlays(&s, &p, 0.0);
        let root = layers.first().expect("page");
        assert!(has_key(root, MODEL_TRIGGER));
        let page = s.settings.page.as_ref().expect("page");
        assert_eq!(page.tagging.provider, "amazon-bedrock");
        assert_eq!(page.tagging.selection().unwrap().as_deref(), Some("amazon-bedrock/anthropic.claude-haiku"));
        let options = model_options(&s.settings.models, "amazon-bedrock", &page.tagging.model);
        assert!(options.iter().any(|option| option.id() == "bedrock-decider" && option.group_label() == Some("Decision")));
        assert!(options.iter().any(|option| option.id() == "anthropic.claude-haiku" && option.group_label() == Some("Chat")));
        let mut form = TaggingForm::from_model(None);
        form.choose_provider("amazon-bedrock", &s.settings.models);
        assert_eq!(form.model, "bedrock-decider");
        assert_eq!(form.selection().unwrap().as_deref(), Some("amazon-bedrock/bedrock-decider"));
        form.choose_provider(AUTO_PROVIDER, &s.settings.models);
        assert_eq!(form.selection().unwrap(), None);
    }

    #[test]
    fn model_fetch_populates_and_fills_missing_choice() {
        let mut s = crate::testing::app();
        s.settings.page = Some(Page {
            section: Section::Tagging,
            voice: VoiceForm::new(voice_call::Settings::default(), Mode::Settings),
            tagging: TaggingForm {
                provider: "amazon-bedrock".into(),
                model: String::new(),
                provider_picker: SelectState::new(),
                model_picker: SelectState::new(),
                error: None,
            },
        });
        let (tx, rx) = std::sync::mpsc::channel();
        s.settings.fetch = Some(rx);
        tx.send(Ok(vec![ModelOption {
            provider: "amazon-bedrock".into(),
            id: "claude-haiku".into(),
            name: "Claude Haiku".into(),
            kind: ModelKind::Chat,
        }]))
        .unwrap();
        assert!(poll(&mut s));
        assert!(!s.settings.loading);
        assert_eq!(s.settings.page.as_ref().unwrap().tagging.model, "claude-haiku");
    }
}
