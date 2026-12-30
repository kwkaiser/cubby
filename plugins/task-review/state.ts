import type { ReviewComment } from "./feedback";
import type { DiffLine, LineKind, ReviewFile, ReviewWorktree, Side } from "./patch";
import { buildRows } from "./tree";
import type { TreeRow } from "./tree";

type Layout = "unified" | "split";
export type Mode = "working" | "branch";
export type Focus = "files" | "diff";

export interface Editing {
    worktree: string;
    worktreeName: string;
    path: string;
    side: Side;
    lineStart: number;
    lineEnd: number;
    lines: { kind: LineKind; text: string }[];
    commentId: number | null;
}

interface Jump {
    worktree: string;
    path: string;
    line: number;
    col: number;
}

interface State {
    loadedKey: string;
    loadingKey: string;
    loading: boolean;
    error: string;
    signature: string;
    mode: Mode;
    layout: Layout;
    highlight: boolean;
    focus: Focus;
    fileCursor: number;
    worktrees: ReviewWorktree[];
    collapsed: Set<string>;
    selected: { worktree: string; path: string } | null;
    line: number;
    col: number;
    visualAnchor: number | null;
    comments: ReviewComment[];
    nextId: number;
    editing: Editing | null;
    message: string;
    pending: string;
    jumps: Jump[];
    jumpIndex: number;
}

export interface ReviewWindow {
    editor: Editor;
    polling: boolean;
    fire(): void;
    copyText(text: string): void;
}

export const st: State = {
    loadedKey: "",
    loadingKey: "",
    loading: false,
    error: "",
    signature: "",
    mode: "working",
    layout: "unified",
    highlight: true,
    focus: "diff",
    fileCursor: 0,
    worktrees: [],
    collapsed: new Set<string>(),
    selected: null,
    line: 0,
    col: 0,
    visualAnchor: null,
    comments: [],
    nextId: 1,
    editing: null,
    message: "",
    pending: "",
    jumps: [],
    jumpIndex: -1,
};

const NONE: ReadonlySet<string> = new Set();

export function treeRows(everything = false): TreeRow[] {
    return buildRows(st.worktrees, everything ? NONE : st.collapsed);
}

export function findWorktree(path: string): ReviewWorktree | null {
    return st.worktrees.find((w) => w.path === path) || null;
}

export function currentFile(): ReviewFile | null {
    if (!st.selected) return null;
    const wt = findWorktree(st.selected.worktree);
    if (!wt) return null;
    return wt.files.find((f) => f.path === st.selected!.path) || null;
}

export function currentLine(): DiffLine | null {
    const file = currentFile();
    if (!file || file.lines.length === 0) return null;
    return file.lines[Math.max(0, Math.min(st.line, file.lines.length - 1))] || null;
}

export function selectedRange(): [number, number] {
    const anchor = st.visualAnchor ?? st.line;
    return [Math.min(anchor, st.line), Math.max(anchor, st.line)];
}
