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

interface CubbyTaskWorktree {
    name: string;
    path: string;
}

interface CubbyTask {
    dir: string;
    topic: string;
    base: string;
    branch: string;
    worktrees: CubbyTaskWorktree[];
}

interface CubbyReviewWorktree {
    path: string;
    ok: boolean;
    error: string | null;
    branch: string | null;
    patch: string;
}

interface CubbyReview {
    mode: string;
    worktrees: CubbyReviewWorktree[];
}

interface CubbyReadFile {
    ok: boolean;
    text: string | null;
    error: string | null;
}

interface CubbyDefinitionMatch {
    worktree: string;
    path: string;
    line: number;
    col: number;
    text: string;
    score: number;
}

interface CubbyDefinitions {
    matches: CubbyDefinitionMatch[];
}

interface CubbyState {
    routed: string | null;
    task: CubbyTask | null;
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
    pluginField: { text: string; focus?: boolean; selAnchor?: number; selFocus?: number };
    pluginFieldMode: { normal: boolean };
    pluginFieldBlur: Record<string, never>;
    blurComposer: Record<string, never>;
    refreshTask: Record<string, never>;
    reveal: { scope: string; key: string };
}

type CubbyHighlightSpan = [start: number, end: number, color: Color];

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
    review(dirs: string[], mode: string): Promise<CubbyReview>;
    highlight(path: string, blocks: string[]): CubbyHighlightSpan[][][];
    readFile(dir: string, path: string): Promise<CubbyReadFile>;
    definitions(dirs: string[], word: string): Promise<CubbyDefinitions>;
}

interface UiEvent {
    selAnchor?: number;
    selFocus?: number;
}

interface UiFieldProps {
    onKey?: UiHandler;
}

interface CubbyWindowExtras {
    OnPanelKey(handler: ComposerKeyHandler): Contribution;
}

declare module "@cubby/native" {
    const native: CubbyNative;
    export = native;
}
