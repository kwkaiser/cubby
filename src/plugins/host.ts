import plugin from "@opencode/plugin";
import signals from "@rune/signal";
import ui from "@rune/ui";
import native from "@cubby/native";

type Setup = { __setup(ctx: unknown): void };
type Text = string | (() => string);

const entry: Setup & { default?: Setup } = require(native.entry());
const half = entry.default ?? entry;

const panels = new Map<string, PanelSpec>();
const dialogs = new Map<string, DialogSpec<any>>();
const popovers = new Map<string, PopoverSpec<any>>();
const commands = new Map<string, CommandSpec>();
const keyHandlers: ComposerKeyHandler[] = [];
const panelKeyHandlers: ComposerKeyHandler[] = [];
let hot: { save: () => any; load: (saved: any) => void } | null = null;
let catalog: Record<string, any> | null = null;

function contribution<T extends { id: string }>(map: Map<string, T>, spec: T): Contribution {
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

function inert(): Contribution {
    return { Withdraw() {}, Refresh() {} };
}

function lazySignal<T extends unknown[] = any[]>(): ScriptSignal<T> {
    return signals.new<T>();
}

function state() {
    return native.state();
}

function interpolate(text: string, args?: Record<string, any>): string {
    if (!args) return text;
    return text.replace(/\{\{\s*([A-Za-z0-9_]+)\s*\}\}/g, (_m, name: string) => (args[name] == null ? "" : String(args[name])));
}

function plural(count: number): PluralCategory {
    return count === 1 ? "one" : "other";
}

function groupDigits(value: number, fraction: number | null): string {
    const fixed = fraction == null ? String(value) : value.toFixed(fraction);
    const neg = fixed.startsWith("-");
    const body = neg ? fixed.slice(1) : fixed;
    const [whole, frac] = body.split(".");
    const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
    return (neg ? "-" : "") + grouped + (frac ? "." + frac : "");
}

function formatNumber(value: number, format?: NumberFormat): string {
    if (!Number.isFinite(value)) return String(value);
    const f: NumberFormat = format || {};
    let v = value;
    let suffix = "";
    if (f.style === "percent") {
        v = value * 100;
        suffix = "%";
    }
    if (f.notation === "compact") {
        const abs = Math.abs(v);
        const units: [number, string][] = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]];
        for (const [n, u] of units) {
            if (abs >= n) {
                const scaled = v / n;
                const digits = Math.abs(scaled) < 10 ? 1 : 0;
                return String(Number(scaled.toFixed(digits))) + u + suffix;
            }
        }
    }
    const max = f.maxFraction;
    let fraction: number | null = null;
    if (max != null) {
        const s = String(Number(v.toFixed(max)));
        const dot = s.indexOf(".");
        fraction = dot < 0 ? 0 : s.length - dot - 1;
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
        return { id: "en", tag: "en", name: "English", direction: "ltr" };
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
} satisfies Partial<I18nService>;

const Sessions: Pick<SessionsService, "Get" | "List" | "Routed" | "Open" | "SetOwner"> & {
    Changed: ScriptSignal<[Session]>;
    RoutedChanged: ScriptSignal<[Session | undefined]>;
} = {
    Get(id) {
        return state().sessions[id] || null;
    },
    List() {
        return Object.values(state().sessions);
    },
    Routed(): Session | null {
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
        return m || {};
    },
    List() {
        return Object.values(state().models).map((m) => ({ providerId: m.providerId, modelId: m.modelId, name: m.modelName ?? m.modelId, free: false, paid: m.paid === true }));
    },
    SetBadges() {},
    SetGoUsage() {},
    Changed: lazySignal(),
} satisfies Partial<ModelsService>;

const Server = {
    RequestAsync<T = any>(method: HttpMethod, path: string, body?: any, options?: ServerRequestOptions) {
        const timeout = options && options.timeout ? options.timeout : 15;
        return native.request<T>(method, path, body == null ? null : body, timeout);
    },
    Resource() {
        return { status: "loading", generation: 0 };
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
} satisfies Partial<ServerService>;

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
        return family === "mono" ? "OpenMono" : "Inter";
    },
    Scheme() {
        return "system";
    },
    SetScheme() {},
    Changed: lazySignal(),
} satisfies Partial<ThemeService>;

function toastHandle(): ToastHandle {
    return { Dismiss() {}, Update() {} };
}

function toast(variant: ToastVariant) {
    return (title: string, description?: string) => {
        native.act("toast", { variant, title, description: description || null });
        return toastHandle();
    };
}

const Toast = {
    Show(spec) {
        native.act("toast", { variant: spec.variant || "default", title: spec.title || "", description: spec.description || null });
        return toastHandle();
    },
    Info: toast("default"),
    Success: toast("success"),
    Error: toast("error"),
} satisfies Partial<ToastService>;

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
} satisfies Partial<LayoutService>;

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
} satisfies Partial<PopoverService>;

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
} satisfies Partial<DialogService>;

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
} satisfies Partial<CommandsService>;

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
} satisfies Partial<SystemService>;

const Images = {
    Load() {
        return null as unknown as ImageId;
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
} satisfies Partial<ImagesService>;

const composerSignals = {
    TextChanged: lazySignal<[string]>(),
    FocusChanged: lazySignal<[boolean]>(),
    Submitted: lazySignal<[ComposerSubmittedEvent]>(),
    PickerChanged: lazySignal<[ComposerPicker | undefined]>(),
};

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
        return { anchor: c.anchor, focus: c.focus, start: Math.min(c.anchor, c.focus), stop: Math.max(c.anchor, c.focus) };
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
        native.act("mode", { mode: mode });
    },
    Send() {
        native.act("send", {});
    },
    ...composerSignals,
} satisfies Partial<ComposerService>;

const services = { I18n, Sessions, Models, Server, Theme, Toast, Layout, Popover, Dialog, Commands, System, Images, Composer };

const ctx = {
    id: native.id(),
    half: "window",
    contract: plugin.contract,
    options: native.options(),
    services,
    GetService(name: string) {
        const svc = (services as Record<string, unknown>)[name];
        if (!svc) throw new Error(`cubby does not provide the ${name} service yet`);
        return svc;
    },
    CreateSignal() {
        return signals.new();
    },
    CreateEditor(initial?: string) {
        let text = initial || "";
        return { Text: () => text, SetText: (t: string) => { text = t; } };
    },
    BindHotState(save: () => any, load: (saved: any) => void) {
        hot = { save, load };
    },
    AddPanel: (spec: PanelSpec) => contribution(panels, spec),
    AddDialog: (spec: DialogSpec<any>) => contribution(dialogs, spec),
    AddPopover: (spec: PopoverSpec<any>) => contribution(popovers, spec),
    AddCommand: (spec: CommandSpec) => contribution(commands, spec),
    OnPanelKey(handler: ComposerKeyHandler) {
        panelKeyHandlers.push(handler);
        return {
            Withdraw() {
                const i = panelKeyHandlers.indexOf(handler);
                if (i >= 0) panelKeyHandlers.splice(i, 1);
            },
            Refresh() {},
        };
    },
    Disposing: signals.new(),
    FocusChanged: signals.new(),
};

for (const name of [
    "AddSetting", "AddSettingsPage", "AddMenuItem", "AddLinkHandler", "AddTitlebarItem", "AddComposerPill",
    "AddCodeBlock", "AddCodeBlockAction", "AddSlot", "AddTheme", "AddFileViewer", "AddMcpTool", "AddWindow",
    "AddMentionProvider",
] satisfies (keyof WindowContext)[]) {
    (ctx as Record<string, unknown>)[name] = inert;
}

half.__setup(ctx);

function text(value: Text): string {
    return typeof value === "function" ? value() : value;
}

const empty = () => ui.col({}, []);

function openId(key: string | null): string | null {
    const prefix = native.id() + ":";
    return key?.startsWith(prefix) ? key.slice(prefix.length) : null;
}

export default {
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
    runCommand(id: string, input?: string | null) {
        const c = commands.get(id);
        if (c && typeof c.run === "function") c.run(input || undefined);
    },
    key(ev: ComposerKeyEvent) {
        for (let i = keyHandlers.length - 1; i >= 0; i--) {
            if (keyHandlers[i](ev)) return true;
        }
        return false;
    },
    hasKeys() {
        return keyHandlers.length > 0;
    },
    panelKey(ev: ComposerKeyEvent) {
        for (let i = panelKeyHandlers.length - 1; i >= 0; i--) {
            if (panelKeyHandlers[i](ev)) return true;
        }
        return false;
    },
    hasPanelKeys() {
        return panelKeyHandlers.length > 0;
    },
    textChanged(value: string) {
        composerSignals.TextChanged.Fire(value);
    },
    sessionChanged(id: string) {
        const s = Sessions.Get(id);
        if (s) Sessions.Changed.Fire(s);
    },
    routedChanged() {
        Sessions.RoutedChanged.Fire(Sessions.Routed() || undefined);
    },
    panel(view: View) {
        const s = state();
        const spec = s.panel ? panels.get(s.panel) : null;
        const width = s.panelFullscreen && s.windowWidth > 0 ? s.windowWidth : s.panelWidth;
        return spec ? spec.render(view, { sessionId: s.routed, width, placement: "side" } as PanelProps) : empty();
    },
    dialog(view: View) {
        const s = state();
        const id = openId(s.dialog);
        const spec = id ? dialogs.get(id) : null;
        return spec ? spec.render(view, { data: s.dialogData ?? undefined }) : empty();
    },
    dismissDialog() {
        const s = state();
        const id = openId(s.dialog);
        const spec = id ? dialogs.get(id) : null;
        if (spec && typeof spec.onDismiss === "function") spec.onDismiss();
    },
    popover(view: View) {
        const s = state();
        const id = openId(s.popover);
        const spec = id ? popovers.get(id) : null;
        return spec ? spec.render(view, { data: s.popoverData ?? undefined }) : empty();
    },
    saveHotState() {
        return hot ? hot.save() : null;
    },
    loadHotState(saved: unknown) {
        if (hot && saved != null) hot.load(saved);
    },
};
