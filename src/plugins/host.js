const ui = require("@rune/ui");
const signals = require("@rune/signal");
const native = require("@wyrda/native");
const half = require(native.entry());

const panels = new Map();
const dialogs = new Map();
const popovers = new Map();
const commands = new Map();
const keyHandlers = [];
let hot = null;
let catalog = null;

function contribution(map, spec) {
    map.set(spec.id, spec);
    native.contributed();
    return {
        Withdraw() {
            if (map.get(spec.id) === spec) {
                map.delete(spec.id);
                native.contributed();
            }
        },
        Refresh() {
            native.contributed();
        },
    };
}

function inert() {
    return { Withdraw() {}, Refresh() {} };
}

function lazySignal() {
    return signals.new();
}

function state() {
    return native.state();
}

function interpolate(text, args) {
    if (!args) return text;
    return text.replace(/\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g, (_m, name) => (args[name] == null ? "" : String(args[name])));
}

function plural(count) {
    return count === 1 ? "one" : "other";
}

function groupDigits(value, fraction) {
    const fixed = fraction == null ? String(value) : value.toFixed(fraction);
    const neg = fixed.startsWith("-");
    const body = neg ? fixed.slice(1) : fixed;
    const [whole, frac] = body.split(".");
    const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
    return (neg ? "-" : "") + grouped + (frac ? "." + frac : "");
}

function formatNumber(value, format) {
    if (!Number.isFinite(value)) return String(value);
    const f = format || {};
    let v = value;
    let suffix = "";
    if (f.style === "percent") {
        v = value * 100;
        suffix = "%";
    }
    if (f.notation === "compact") {
        const abs = Math.abs(v);
        const units = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]];
        for (const [n, u] of units) {
            if (abs >= n) {
                const scaled = v / n;
                const digits = Math.abs(scaled) < 10 ? 1 : 0;
                return String(Number(scaled.toFixed(digits))) + u + suffix;
            }
        }
    }
    const max = f.maximumFractionDigits;
    const min = f.minimumFractionDigits;
    let fraction = null;
    if (max != null) {
        fraction = max;
        let s = v.toFixed(max);
        if (min == null || min < max) {
            s = String(Number(s));
            const dot = s.indexOf(".");
            const have = dot < 0 ? 0 : s.length - dot - 1;
            fraction = Math.max(min || 0, have);
        }
    } else if (min != null) {
        fraction = min;
    } else if (!Number.isInteger(v)) {
        fraction = Math.min(3, String(v).split(".")[1].length);
    }
    return groupDigits(fraction == null ? v : Number(v.toFixed(fraction)), fraction) + suffix;
}

const I18n = {
    T(key, args) {
        if (catalog === null) catalog = native.catalog();
        let text = catalog[key];
        if (args && typeof args.count === "number") {
            const forms = catalog[key + "." + plural(args.count)] || catalog[key + ".other"];
            if (forms) text = forms;
        }
        return interpolate(text == null ? key : text, args);
    },
    Has(key) {
        if (catalog === null) catalog = native.catalog();
        return catalog[key] != null;
    },
    Locale() {
        return { id: "en", name: "English", direction: "ltr" };
    },
    Direction() {
        return "ltr";
    },
    Plural: plural,
    Number: formatNumber,
    Date(ms, _style) {
        return new Date(ms).toISOString().replace("T", " ").slice(0, 16);
    },
    RelativeTime(value, unit) {
        const n = Math.abs(value);
        const label = n === 1 ? unit : unit + "s";
        return value < 0 ? `${n} ${label} ago` : `in ${n} ${label}`;
    },
    RelativeDay(days) {
        return days === 0 ? "today" : days === -1 ? "yesterday" : days === 1 ? "tomorrow" : null;
    },
    List(items) {
        if (items.length <= 2) return items.join(" and ");
        return items.slice(0, -1).join(", ") + ", and " + items[items.length - 1];
    },
    Changed: lazySignal(),
};

const Sessions = {
    Get(id) {
        return state().sessions[id] || null;
    },
    List() {
        return Object.values(state().sessions);
    },
    Routed() {
        const s = state();
        return s.routed ? s.sessions[s.routed] || null : null;
    },
    Open() {
        const r = Sessions.Routed();
        return r ? [r] : [];
    },
    SetOwner() {},
    Changed: lazySignal(),
    RoutedChanged: lazySignal(),
};

const Models = {
    Get(providerId, modelId) {
        const m = state().models[providerId + "/" + modelId];
        return m || { providerName: null, modelName: null, contextLimit: null, outputLimit: null, paid: null };
    },
    List() {
        return Object.values(state().models).map((m) => ({ providerId: m.providerId, modelId: m.modelId, name: m.modelName }));
    },
    SetBadges() {},
    SetGoUsage() {},
    Changed: lazySignal(),
};

const Server = {
    RequestAsync(method, path, body, options) {
        const timeout = options && options.timeout ? options.timeout : 15;
        return native.request(method, path, body == null ? null : body, timeout);
    },
    Resource() {
        return { loading: true, json: null, items: null, error: null };
    },
    Invalidate() {},
    OnEvent() {
        return lazySignal();
    },
    EncodeUri(text) {
        return encodeURIComponent(text);
    },
    Version() {
        return null;
    },
    IsLocal() {
        return true;
    },
    IsLive() {
        return state().live;
    },
    CanWrite() {
        return true;
    },
    Connected: lazySignal(),
};

const Theme = {
    Current() {
        const s = state();
        return { id: s.theme, name: s.theme, dark: s.dark, scheme: s.dark ? "dark" : "light" };
    },
    IsDark() {
        return state().dark;
    },
    Resolve(color) {
        return native.resolve(color);
    },
    Font(family) {
        return family === "mono" ? "ui-monospace" : "system-ui";
    },
    Scheme() {
        return "system";
    },
    SetScheme() {},
    Changed: lazySignal(),
};

function toast(variant) {
    return (title, description) => {
        native.act("toast", { variant, title, description: description || null });
        return { Dismiss() {} };
    };
}

const Toast = {
    Show(spec) {
        native.act("toast", { variant: spec.variant || "default", title: spec.title || "", description: spec.description || null });
        return { Dismiss() {} };
    },
    Info: toast("default"),
    Success: toast("success"),
    Error: toast("error"),
};

const Layout = {
    OpenPanel(id) {
        native.act("openPanel", { id });
    },
    TogglePanel(id) {
        native.act("togglePanel", { id });
    },
    ClosePanel(id) {
        native.act("closePanel", { id });
    },
    HidePanel(id) {
        native.act("closePanel", { id });
    },
    PanelState() {
        return "closed";
    },
    SideWidth() {
        return state().panelWidth;
    },
    ResizeSide() {},
    SetPanelCompact() {},
    StoredPanels() {
        return [];
    },
    ScrollGet() {
        return null;
    },
    ScrollSet() {},
    OpenSettings() {},
    NewDraft() {
        native.act("newSession", {});
    },
    Narrow() {
        return false;
    },
    RegionOpen() {
        return state().panelOpen;
    },
    RegionFocused() {
        return false;
    },
    Focus() {},
};

const Popover = {
    Open(spec) {
        native.act("openPopover", { id: spec.id, data: spec.data || null });
    },
    Toggle(spec) {
        native.act("togglePopover", { id: spec.id, data: spec.data || null });
    },
    Close() {
        native.act("closePopover", {});
    },
    IsOpen(id) {
        return state().popover === native.id() + ":" + id;
    },
};

const Dialog = {
    Open(id, data) {
        native.act("openDialog", { id, data: data || null });
    },
    Close() {
        native.act("closeDialog", {});
    },
    IsOpen(id) {
        return state().dialog === native.id() + ":" + id;
    },
    AnyOpen() {
        return state().dialog != null;
    },
};

const Commands = {
    Run(id, input) {
        const own = commands.get(id) || commands.get(id.replace(native.id() + ".", ""));
        if (own && typeof own.run === "function") {
            own.run(input);
            return true;
        }
        native.act("runCommand", { id, input: input == null ? null : input });
        return true;
    },
    Keybind() {
        return null;
    },
};

const System = {
    CopyText(text) {
        native.act("copy", { text });
    },
    OpenExternal(url) {
        native.act("open", { target: url });
    },
    Reveal(path) {
        native.act("open", { target: path });
    },
    OpenPath(path) {
        native.act("open", { target: path });
        return true;
    },
    Now() {
        return Date.now();
    },
    UtcOffset() {
        return 0;
    },
    RandomId() {
        return Math.random().toString(36).slice(2) + Date.now().toString(36);
    },
};

const Images = {
    Load() {
        return null;
    },
    LoadWorkspace() {
        return null;
    },
    State() {
        return { status: "failed" };
    },
    VideoFailed() {
        return true;
    },
    FromEncoded() {
        return null;
    },
    FromSvg() {
        return null;
    },
    FromRgba() {
        return null;
    },
    Release() {},
};

const composerSignals = { TextChanged: lazySignal(), FocusChanged: lazySignal(), Submitted: lazySignal(), PickerChanged: lazySignal() };

function composer() {
    return state().composer;
}

const Composer = {
    Active() {
        return true;
    },
    Directory() {
        return composer().directory;
    },
    Text() {
        return composer().text;
    },
    SetText(text) {
        native.act("setText", { text });
        native.patchComposer({ text, anchor: text.length, focus: text.length });
    },
    InsertText(text) {
        native.act("insertText", { text });
    },
    InsertPill(id, label) {
        native.act("insertText", { text: label });
    },
    Selection() {
        const c = composer();
        return { anchor: c.anchor, focus: c.focus };
    },
    SetSelection(anchor, focus) {
        native.act("setSelection", { anchor, focus });
        native.patchComposer({ anchor, focus });
        return true;
    },
    Focus() {
        native.act("focus", {});
    },
    Focused() {
        return composer().focused;
    },
    Composing() {
        return false;
    },
    IsEmpty() {
        return composer().text.length === 0;
    },
    Agent() {
        return composer().agent;
    },
    RevealCaret() {},
    SetGhostText() {},
    ClearGhostText() {},
    Model() {
        return null;
    },
    Picker() {
        return null;
    },
    Delivery() {
        return "send";
    },
    Quotable() {
        return false;
    },
    OnKey(handler) {
        keyHandlers.push(handler);
        return {
            Withdraw() {
                const i = keyHandlers.indexOf(handler);
                if (i >= 0) keyHandlers.splice(i, 1);
            },
            Refresh() {},
        };
    },
    SetMode(mode) {
        native.act("mode", { mode: mode == null ? null : String(mode) });
    },
    Send() {
        native.act("send", {});
    },
    ...composerSignals,
};

const services = { I18n, Sessions, Models, Server, Theme, Toast, Layout, Popover, Dialog, Commands, System, Images, Composer };

const ctx = {
    id: native.id(),
    half: "window",
    contract: require("@opencode/plugin").contract,
    options: native.options(),
    services,
    GetService(name) {
        const svc = services[name];
        if (!svc) throw new Error(`wyrda does not provide the ${name} service yet`);
        return svc;
    },
    CreateSignal() {
        return signals.new();
    },
    CreateEditor(initial) {
        let text = initial || "";
        return { Text: () => text, SetText: (t) => { text = t; } };
    },
    BindHotState(save, load) {
        hot = { save, load };
    },
    AddPanel: (spec) => contribution(panels, spec),
    AddDialog: (spec) => contribution(dialogs, spec),
    AddPopover: (spec) => contribution(popovers, spec),
    AddCommand: (spec) => contribution(commands, spec),
    Disposing: signals.new(),
    FocusChanged: signals.new(),
};

for (const name of [
    "AddSetting", "AddSettingsPage", "AddMenuItem", "AddLinkHandler", "AddTitlebarItem", "AddComposerPill",
    "AddCodeBlock", "AddCodeBlockAction", "AddSlot", "AddTheme", "AddFileViewer", "AddMcpTool", "AddWindow",
    "AddMentionProvider",
]) {
    ctx[name] = inert;
}

half.__setup(ctx);

function text(value) {
    return typeof value === "function" ? value() : value;
}

const empty = () => ui.col({}, []);

module.exports = {
    panels() {
        return [...panels.values()].map((p) => ({ id: p.id, title: String(text(p.title) || p.id) }));
    },
    commands() {
        return [...commands.values()].map((c) => ({
            id: c.id,
            title: String(text(c.title) || c.id),
            slash: c.slash ? (typeof c.slash === "string" ? c.slash : c.slash.name || c.id) : null,
            description: c.description ? String(text(c.description)) : "",
        }));
    },
    runCommand(id, input) {
        const c = commands.get(id);
        if (c && typeof c.run === "function") c.run(input || undefined);
    },
    key(ev) {
        for (let i = keyHandlers.length - 1; i >= 0; i--) {
            if (keyHandlers[i](ev)) return true;
        }
        return false;
    },
    hasKeys() {
        return keyHandlers.length > 0;
    },
    textChanged(value) {
        composerSignals.TextChanged.Fire(value);
    },
    sessionChanged(id) {
        const s = Sessions.Get(id);
        if (s) Sessions.Changed.Fire(s);
    },
    routedChanged() {
        Sessions.RoutedChanged.Fire(Sessions.Routed() || undefined);
    },
    panel(view) {
        const s = state();
        const spec = panels.get(s.panel);
        return spec ? spec.render(view, { sessionId: s.routed, width: s.panelWidth, placement: "side" }) : empty();
    },
    dialog(view) {
        const s = state();
        const id = s.dialog && s.dialog.startsWith(native.id() + ":") ? s.dialog.slice(native.id().length + 1) : null;
        const spec = id ? dialogs.get(id) : null;
        return spec ? spec.render(view, s.dialogData || {}) : empty();
    },
    dismissDialog() {
        const s = state();
        const id = s.dialog && s.dialog.startsWith(native.id() + ":") ? s.dialog.slice(native.id().length + 1) : null;
        const spec = id ? dialogs.get(id) : null;
        if (spec && typeof spec.onDismiss === "function") spec.onDismiss();
    },
    popover(view) {
        const s = state();
        const id = s.popover && s.popover.startsWith(native.id() + ":") ? s.popover.slice(native.id().length + 1) : null;
        const spec = id ? popovers.get(id) : null;
        return spec ? spec.render(view, s.popoverData || {}) : empty();
    },
    saveHotState() {
        return hot ? hot.save() : null;
    },
    loadHotState(saved) {
        if (hot && saved != null) hot.load(saved);
    },
};
