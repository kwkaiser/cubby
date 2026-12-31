interface ComposerKeyEvent {
    key: string;
    shift: boolean;
    ctrl: boolean;
    alt: boolean;
    meta: boolean;
}

type ComposerKeyHandler = (ev: ComposerKeyEvent) => boolean;

interface ComposerService {
    OnKey(handler: ComposerKeyHandler): Contribution;
    SetMode(mode: string | null): void;
    Send(): void;
}

interface EditorSelection {
    anchor: number;
    focus: number;
}

interface ThemeInfo {
    dark: boolean;
}

interface UiMarkdownProps {
    color?: Color;
}

interface CubbyComposerState {
    text: string;
    anchor: number;
    focus: number;
    focused: boolean;
    directory: string;
    agent: string | null;
}

interface CubbyState {
    routed: string | null;
    sessions: Record<string, Session>;
    models: Record<string, ModelInfo & { providerId: string; modelId: string }>;
    dark: boolean;
    theme: string;
    live: boolean;
    panel: string | null;
    panelKey: string | null;
    panelOpen: boolean;
    panelWidth: number;
    panelFullscreen: boolean;
    windowWidth: number;
    dialog: string | null;
    dialogData: Record<string, unknown> | null;
    popover: string | null;
    popoverData?: Record<string, unknown> | null;
    composer: CubbyComposerState;
}

interface CubbyActions {
    toast: { variant: ToastVariant; title: string; description: string | null };
    openPanel: { id: string };
    togglePanel: { id: string };
    closePanel: { id: string };
    togglePanelFullscreen: Record<string, never>;
    openPopover: { id: string; data: unknown };
    togglePopover: { id: string; data: unknown };
    closePopover: Record<string, never>;
    openDialog: { id: string; data: unknown };
    closeDialog: Record<string, never>;
    newSession: Record<string, never>;
    runCommand: { id: string; input: string | null };
    copy: { text: string };
    open: { target: string };
    setText: { text: string };
    insertText: { text: string };
    setSelection: { anchor: number; focus: number };
    focus: Record<string, never>;
    mode: { mode: string | null };
    send: Record<string, never>;
}

interface CubbyNative {
    id(): string;
    entry(): string;
    options(): Record<string, unknown>;
    catalog(): Record<string, any>;
    state(): CubbyState;
    contributed(): void;
    resolve(color: string): string;
    act<K extends keyof CubbyActions>(kind: K, data: CubbyActions[K]): void;
    patchComposer(patch: Partial<CubbyComposerState>): void;
    request<T>(method: string, path: string, body: unknown, timeout: number): Promise<ServerResponse<T>>;
}

declare module "@cubby/native" {
    const native: CubbyNative;
    export = native;
}
