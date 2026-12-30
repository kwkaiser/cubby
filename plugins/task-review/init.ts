import plugin from "@opencode/plugin";
import ui from "@opencode/ui";
import native from "@cubby/native";
import { formatReview } from "./feedback";
import type { ReviewComment } from "./feedback";
import { buildSplitRows, buildWorktrees, lineNumber, lineSide, worktreesSignature } from "./patch";
import type { DiffLine, LineKind, ReviewFile, ReviewWorktree, Side } from "./patch";
import { buildRows, dirKey, parentPath, rowKey } from "./tree";
import type { TreeRow } from "./tree";
import * as vim from "./vim";
import { clampCol, isWordChar, wordAt } from "./words";

const T_TITLE = { size: 14, weight: "medium", color: "text-strong" } as const;
const T_MED = { size: 13, weight: "medium", color: "text-strong" } as const;
const T_BODY_MUTED = { size: 13, color: "text-weak" } as const;
const T_SMALL = { size: 12, color: "text-weak" } as const;
const T_FAINT = { size: 12, color: "text-weaker" } as const;
const T_MONO = { size: 13, mono: true, color: "text-chrome", lineHeight: 24 } as const;
const T_MONO_SMALL = { size: 12, mono: true, color: "text-weak", lineHeight: 18 } as const;
const LINE_H = 24;
const FILE_ROW_H = 28;
const HUNK_H = 24;
const FILE_HEADER_H = 36;
const TREE_INDENT = 18;
const MAX_LINE_SPANS = 2000;

type Layout = "unified" | "split";
type Mode = "working" | "branch";
type Focus = "files" | "diff";

interface Editing {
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

const st: State = {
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

const vimBuf = vim.create();

const NONE: ReadonlySet<string> = new Set();

function treeRows(everything = false): TreeRow[] {
    return buildRows(st.worktrees, everything ? NONE : st.collapsed);
}

function taskKey(task: CubbyTask | null, mode: Mode): string {
    if (!task) return "";
    return `${task.dir}|${task.topic}|${task.worktrees.map((w) => w.path).join(",")}|${mode}`;
}

function findWorktree(path: string): ReviewWorktree | null {
    return st.worktrees.find((w) => w.path === path) || null;
}

function expandAncestors(worktree: string, path: string): void {
    let dir = path;
    while (dir !== "") {
        dir = parentPath(dir);
        st.collapsed.delete(dirKey(worktree, dir));
    }
}

function cursorRow(): TreeRow | null {
    const rows = treeRows();
    return rows[Math.max(0, Math.min(st.fileCursor, rows.length - 1))] || null;
}

function placeCursor(target: Pick<TreeRow, "kind" | "worktree" | "path"> | null): void {
    const rows = treeRows();
    if (target) {
        const exact = rows.findIndex((row) => row.kind === target.kind && row.worktree === target.worktree && row.path === target.path);
        if (exact >= 0) {
            st.fileCursor = exact;
            return;
        }
        let dir = target.path;
        while (dir !== "") {
            dir = parentPath(dir);
            const above = rows.findIndex((row) => row.kind !== "file" && row.worktree === target.worktree && row.path === dir);
            if (above >= 0) {
                st.fileCursor = above;
                return;
            }
        }
    }
    clampFileCursor();
}

function setCollapsed(worktree: string, dir: string, collapse: boolean): void {
    const before = cursorRow();
    if (collapse) st.collapsed.add(dirKey(worktree, dir));
    else st.collapsed.delete(dirKey(worktree, dir));
    placeCursor(before);
}

function currentFile(): ReviewFile | null {
    if (!st.selected) return null;
    const wt = findWorktree(st.selected.worktree);
    if (!wt) return null;
    return wt.files.find((f) => f.path === st.selected!.path) || null;
}

function currentLine(): DiffLine | null {
    const file = currentFile();
    if (!file || file.lines.length === 0) return null;
    return file.lines[Math.max(0, Math.min(st.line, file.lines.length - 1))] || null;
}

function clampFileCursor(): void {
    st.fileCursor = Math.max(0, Math.min(st.fileCursor, treeRows().length - 1));
}

function syncFileCursor(): void {
    placeCursor(st.selected ? { kind: "file", ...st.selected } : null);
}

function statusMark(file: ReviewFile): { letter: string; color: Color } {
    if (file.status === "added") return { letter: "A", color: "status-success" };
    if (file.status === "deleted") return { letter: "D", color: "status-danger" };
    if (file.status === "renamed") return { letter: "R", color: "status-info" };
    return { letter: "M", color: "status-warning" };
}

function styledLine(text: string, spans: CubbyHighlightSpan[]): UiRichItem[] {
    const items: UiRichItem[] = [];
    let at = 0;
    for (const [start, end, color] of spans) {
        if (start > at) items.push(text.slice(at, start));
        items.push({ text: text.slice(start, end), color });
        at = end;
    }
    if (at < text.length) items.push(text.slice(at));
    return items;
}

const styledFiles = new WeakMap<ReviewFile, (UiRichItem[] | null)[]>();

function styledLines(file: ReviewFile): (UiRichItem[] | null)[] {
    const cached = styledFiles.get(file);
    if (cached) return cached;
    const blocks: string[][] = [];
    const places = file.lines.map((line) => {
        const oldBlock = line.hunk * 2;
        while (blocks.length < oldBlock + 2) blocks.push([]);
        if (line.kind !== "add") blocks[oldBlock].push(line.text);
        if (line.kind !== "del") blocks[oldBlock + 1].push(line.text);
        const block = line.kind === "del" ? oldBlock : oldBlock + 1;
        return { block, row: blocks[block].length - 1 };
    });
    const spans = native.highlight(file.path, blocks.map((block) => block.join("\n")));
    const out = file.lines.map((line, i) => {
        const found = spans[places[i].block]?.[places[i].row];
        return found && found.length > 0 && found.length <= MAX_LINE_SPANS ? styledLine(line.text, found) : null;
    });
    styledFiles.set(file, out);
    return out;
}

export default plugin.defineWindow((ctx) => {
    const changed = ctx.CreateSignal();
    const editor = ctx.CreateEditor("");
    const extra = ctx as unknown as CubbyWindowExtras;
    const System = ctx.GetService("System");

    function fire(): void {
        changed.Fire();
    }

    function ensureSelection(): void {
        if (st.selected) {
            const file = currentFile();
            if (file && file.lines.length > 0) {
                st.line = Math.max(0, Math.min(st.line, file.lines.length - 1));
                const line = file.lines[st.line];
                st.col = clampCol(line.text, st.col);
                return;
            }
        }
        const visibleFile = treeRows().find((row) => row.kind === "file");
        if (visibleFile) {
            st.selected = { worktree: visibleFile.worktree, path: visibleFile.path };
            st.line = 0;
            st.col = 0;
            st.visualAnchor = null;
            return;
        }
        const hiddenFile = treeRows(true).find((row) => row.kind === "file");
        if (hiddenFile) {
            st.selected = { worktree: hiddenFile.worktree, path: hiddenFile.path };
            st.line = 0;
            st.col = 0;
            st.visualAnchor = null;
            expandAncestors(hiddenFile.worktree, hiddenFile.path);
            return;
        }
        st.selected = null;
        st.fileCursor = 0;
    }

    function moveFileCursor(delta: number): void {
        const rows = treeRows();
        if (rows.length === 0) {
            st.fileCursor = 0;
            return;
        }
        st.fileCursor = Math.max(0, Math.min(st.fileCursor + delta, rows.length - 1));
        native.act("blurComposer", {});
    }

    function setFocus(next: Focus): void {
        st.pending = "";
        if (st.focus !== next) {
            st.visualAnchor = null;
            if (st.message === "-- VISUAL --") st.message = "";
        }
        st.focus = next;
        if (next === "files") clampFileCursor();
        native.act("blurComposer", {});
        fire();
    }

    function toggleFocus(): void {
        setFocus(st.focus === "files" ? "diff" : "files");
    }

    function selectFile(worktree: string, path: string): void {
        st.selected = { worktree, path };
        st.line = 0;
        st.col = 0;
        st.visualAnchor = null;
        st.pending = "";
        st.focus = "files";
        expandAncestors(worktree, path);
        syncFileCursor();
        native.act("blurComposer", {});
        fire();
    }

    function moveFile(delta: 1 | -1): void {
        const files = treeRows(true).filter((row) => row.kind === "file");
        const shown = new Set(treeRows().map(rowKey));
        const selected = st.selected;
        const current = selected ? files.findIndex((row) => row.worktree === selected.worktree && row.path === selected.path) : -1;
        const from = current < 0 && delta < 0 ? 0 : current;
        for (let step = 1; step <= files.length; step++) {
            const row = files[(from + delta * step + files.length * 2) % files.length];
            if (!shown.has(rowKey(row))) continue;
            if (selected && row.worktree === selected.worktree && row.path === selected.path) return;
            st.selected = { worktree: row.worktree, path: row.path };
            st.line = 0;
            st.col = 0;
            st.visualAnchor = null;
            st.message = "";
            syncFileCursor();
            return;
        }
    }

    function collapseAtCursor(): void {
        const row = cursorRow();
        if (!row) return;
        if (row.expandable && !row.collapsed) setCollapsed(row.worktree, row.path, true);
        else if (row.kind !== "repo") setCollapsed(row.worktree, parentPath(row.path), true);
    }

    function expandAtCursor(): void {
        const row = cursorRow();
        if (!row) return;
        if (row.kind === "file") openFileAtCursor();
        else if (row.collapsed) setCollapsed(row.worktree, row.path, false);
    }

    function diffLineKey(file: ReviewFile): string {
        if (st.line === 0) return st.layout === "split" ? "split-hunk-0" : "hunk-0";
        if (st.layout !== "split") return `line-${st.line}`;
        return `split-row-${buildSplitRows(file).findIndex((row) => row.leftIndex === st.line || row.rightIndex === st.line)}`;
    }

    function cursorPosition(): string {
        return [st.fileCursor, st.selected?.worktree, st.selected?.path, st.line].join("\u0000");
    }

    function revealCursor(): void {
        const row = cursorRow();
        if (row) native.act("reveal", { scope: "task-review-sidebar", key: rowKey(row) });
        const file = currentFile();
        if (file) native.act("reveal", { scope: "task-review-diff-scroll", key: diffLineKey(file) });
    }

    function openFileAtCursor(): void {
        const rows = treeRows();
        if (rows.length === 0) return;
        const idx = Math.max(0, Math.min(st.fileCursor, rows.length - 1));
        const row = rows[idx];
        st.fileCursor = idx;
        if (row.kind !== "file") {
            if (row.expandable) setCollapsed(row.worktree, row.path, !row.collapsed);
            st.visualAnchor = null;
            st.pending = "";
            st.message = "";
            native.act("blurComposer", {});
            fire();
            return;
        }
        const same = st.selected !== null && st.selected.worktree === row.worktree && st.selected.path === row.path;
        if (!same) {
            st.selected = { worktree: row.worktree, path: row.path };
            st.line = 0;
            st.col = 0;
        } else {
            const file = currentFile();
            if (file && file.lines.length > 0) {
                st.line = Math.max(0, Math.min(st.line, file.lines.length - 1));
                const line = file.lines[st.line];
                st.col = clampCol(line.text, st.col);
            }
        }
        st.visualAnchor = null;
        st.pending = "";
        st.focus = "diff";
        st.message = "";
        native.act("blurComposer", {});
        fire();
    }

    function applyWorktrees(next: ReviewWorktree[]): void {
        const prevFile = currentFile();
        const prevLine = prevFile && prevFile.lines.length > 0 ? prevFile.lines[Math.max(0, Math.min(st.line, prevFile.lines.length - 1))] : null;
        const prevSide = prevLine ? lineSide(prevLine) : null;
        const prevNum = prevLine && prevSide ? lineNumber(prevLine, prevSide) : null;
        const prevCursor = cursorRow();
        const prevSelected = st.selected ? { ...st.selected } : null;
        st.worktrees = next;
        let kept = false;
        if (prevSelected) {
            const wt = findWorktree(prevSelected.worktree);
            const file = wt ? wt.files.find((f) => f.path === prevSelected.path) : null;
            if (file && file.lines.length > 0) {
                st.selected = prevSelected;
                let index = -1;
                if (prevNum !== null && prevSide) {
                    index = file.lines.findIndex((l) => lineSide(l) === prevSide && lineNumber(l, prevSide) === prevNum);
                    if (index < 0) index = file.lines.findIndex((l) => lineNumber(l, "new") === prevNum || lineNumber(l, "old") === prevNum);
                }
                if (index < 0) index = Math.min(st.line, file.lines.length - 1);
                st.line = Math.max(0, Math.min(index, file.lines.length - 1));
                const line = file.lines[st.line];
                st.col = clampCol(line.text, st.col);
                st.visualAnchor = null;
                kept = true;
            }
        }
        if (!kept) {
            ensureSelection();
            syncFileCursor();
        } else {
            placeCursor(prevCursor);
        }
    }

    let pollBusy = false;

    async function load(task: CubbyTask | null): Promise<void> {
        if (!task || task.worktrees.length === 0) {
            st.worktrees = [];
            st.loadedKey = "";
            st.loadingKey = "";
            st.loading = false;
            st.signature = "";
            st.error = "";
            st.editing = null;
            st.selected = null;
            st.fileCursor = 0;
            return;
        }
        const key = taskKey(task, st.mode);
        if (st.loadedKey === key) return;
        if (st.loadingKey === key) return;
        st.worktrees = [];
        st.selected = null;
        st.editing = null;
        st.signature = "";
        st.loadingKey = key;
        st.loading = true;
        st.error = "";
        try {
            const res = await native.review(task.worktrees.map((w) => w.path), st.mode);
            if (st.loadingKey !== key) return;
            const next = buildWorktrees(task, res);
            applyWorktrees(next);
            st.signature = worktreesSignature(next);
            st.loadedKey = key;
            st.loading = false;
            st.loadingKey = "";
            st.message = "";
        } catch (e) {
            if (st.loadingKey !== key) return;
            st.loading = false;
            st.loadingKey = "";
            st.loadedKey = key;
            st.worktrees = [];
            st.selected = null;
            st.signature = "";
            st.error = String(e);
        }
        fire();
    }

    async function pollRefresh(task: CubbyTask): Promise<void> {
        if (pollBusy || st.loading) return;
        const mode = st.mode;
        const key = taskKey(task, mode);
        if (st.loadedKey !== key) return;
        pollBusy = true;
        try {
            const res = await native.review(task.worktrees.map((w) => w.path), mode);
            if (st.mode !== mode) return;
            if (st.loadingKey !== "") return;
            const live = native.state().task || null;
            if (!live || taskKey(live, st.mode) !== key) return;
            if (st.loadedKey !== key) return;
            const next = buildWorktrees(task, res);
            const signature = worktreesSignature(next);
            if (signature === st.signature) return;
            applyWorktrees(next);
            st.signature = signature;
            st.error = "";
            fire();
        } catch {
        } finally {
            pollBusy = false;
        }
    }

    function selectLine(index: number, col: number | null = null): void {
        const file = currentFile();
        if (!file || file.lines.length === 0) return;
        st.line = Math.max(0, Math.min(index, file.lines.length - 1));
        const line = file.lines[st.line];
        if (col !== null) st.col = clampCol(line.text, col);
        else st.col = clampCol(line.text, Math.min(st.col, line.text.length));
        st.focus = "diff";
        st.pending = "";
        native.act("blurComposer", {});
    }

    function moveLine(delta: number): void {
        const file = currentFile();
        if (!file) return;
        const next = Math.max(0, Math.min(st.line + delta, Math.max(0, file.lines.length - 1)));
        st.line = next;
        const line = file.lines[next];
        if (line) st.col = clampCol(line.text, st.col);
    }

    function nextHunk(direction: number): void {
        const file = currentFile();
        if (!file) return;
        const cur = file.lines[st.line];
        if (!cur) return;
        let i = st.line;
        while (true) {
            i += direction;
            if (i < 0 || i >= file.lines.length) return;
            if (file.lines[i].hunk !== cur.hunk) {
                st.line = i;
                st.col = 0;
                native.act("blurComposer", {});
                return;
            }
        }
    }

    function pushJump(): void {
        const file = currentFile();
        if (!file || !st.selected) return;
        const line = file.lines[st.line];
        if (!line) return;
        const num = lineNumber(line, "new") ?? lineNumber(line, "old") ?? 1;
        st.jumps = st.jumps.slice(0, st.jumpIndex + 1);
        st.jumps.push({ worktree: st.selected.worktree, path: st.selected.path, line: num, col: st.col });
        if (st.jumps.length > 100) st.jumps.shift();
        st.jumpIndex = st.jumps.length - 1;
    }

    function jumpHistory(dir: number): void {
        const next = st.jumpIndex + dir;
        if (next < 0 || next >= st.jumps.length) return;
        st.jumpIndex = next;
        const j = st.jumps[next];
        const wt = findWorktree(j.worktree);
        if (!wt) return;
        const file = wt.files.find((f) => f.path === j.path);
        if (!file) return;
        expandAncestors(j.worktree, j.path);
        st.selected = { worktree: j.worktree, path: j.path };
        let index = file.lines.findIndex((l) => (l.newNo ?? l.oldNo) === j.line);
        if (index < 0) index = Math.max(0, Math.min(j.line - 1, file.lines.length - 1));
        st.line = index;
        st.col = j.col;
        st.visualAnchor = null;
        st.focus = "diff";
        st.pending = "";
        syncFileCursor();
        native.act("blurComposer", {});
    }

    function commentsFor(file: ReviewFile): ReviewComment[] {
        return st.comments.filter((c) => c.worktree === file.worktree && c.path === file.path);
    }

    function selectedRange(): [number, number] {
        const anchor = st.visualAnchor ?? st.line;
        return [Math.min(anchor, st.line), Math.max(anchor, st.line)];
    }

    function commentOnLine(file: ReviewFile, line: DiffLine): ReviewComment | undefined {
        return commentsOnLine(file, line).at(-1);
    }

    function editOrCreateCommentAtCursor(): void {
        const file = currentFile();
        const line = currentLine();
        if (file && line) {
            const [a, b] = selectedRange();
            for (let i = a; i <= b; i++) {
                const l = file.lines[i];
                if (!l) continue;
                const existing = commentOnLine(file, l);
                if (existing) {
                    editComment(existing);
                    return;
                }
            }
        }
        openEditorForSelection();
    }

    function openEditorForSelection(): void {
        const file = currentFile();
        if (!file) return;
        const line = currentLine();
        if (!line) return;
        const [a, b] = selectedRange();
        const startLine = file.lines[a];
        const endLine = file.lines[b];
        const side = lineSide(startLine);
        const startNum = lineNumber(startLine, side) ?? lineNumber(startLine, side === "old" ? "new" : "old");
        const endNum = lineNumber(endLine, side) ?? lineNumber(endLine, side === "old" ? "new" : "old");
        if (startNum === null || endNum === null) return;
        st.editing = {
            worktree: file.worktree,
            worktreeName: file.worktreeName,
            path: file.path,
            side,
            lineStart: Math.min(startNum, endNum),
            lineEnd: Math.max(startNum, endNum),
            lines: file.lines.slice(a, b + 1).map((l) => ({ kind: l.kind, text: l.text })),
            commentId: null,
        };
        st.visualAnchor = null;
        st.pending = "";
        st.focus = "diff";
        startEditor("");
        fire();
    }

    function editComment(comment: ReviewComment): void {
        st.editing = {
            worktree: comment.worktree,
            worktreeName: comment.worktreeName,
            path: comment.path,
            side: comment.side,
            lineStart: comment.lineStart,
            lineEnd: comment.lineEnd,
            lines: comment.lines,
            commentId: comment.id,
        };
        st.visualAnchor = null;
        st.pending = "";
        st.focus = "diff";
        startEditor(comment.comment);
        fire();
    }

    function startEditor(text: string): void {
        vim.reset(vimBuf, text, text.length);
        native.act("pluginFieldMode", { normal: false });
        native.act("pluginField", { text, focus: true, selAnchor: text.length, selFocus: text.length });
    }

    function vimLabel(): string {
        return vimBuf.mode === "normal" ? "NORMAL" : "INSERT";
    }

    function handleEditorKey(ev: UiEvent): void {
        if (!st.editing) return;
        const result = vim.handle(vimBuf, {
            key: ev.keyName || "",
            text: ev.text || "",
            shift: ev.shift === true,
            ctrl: ev.ctrl === true,
            alt: ev.alt === true,
            meta: ev.meta === true,
            selAnchor: typeof ev.selAnchor === "number" ? ev.selAnchor : 0,
            selFocus: typeof ev.selFocus === "number" ? ev.selFocus : (ev.text || "").length,
        });
        if (result.kind === "commit") {
            commitEditor(result.text);
            return;
        }
        if (result.kind === "cancel") {
            closeEditor();
            return;
        }
        if (result.kind === "sync") {
            const text = result.text;
            const cursor = Math.max(0, Math.min(result.cursor, text.length));
            const end = result.mode === "normal" && cursor < text.length && text[cursor] !== "\n" ? cursor + 1 : cursor;
            native.act("pluginFieldMode", { normal: result.mode === "normal" });
            native.act("pluginField", { text, focus: true, selAnchor: cursor, selFocus: end });
            fire();
        }
    }

    function commitEditor(text: string): void {
        if (!st.editing) return;
        const editing = st.editing;
        const body = text.trim();
        if (editing.commentId !== null) {
            const existing = st.comments.find((c) => c.id === editing.commentId);
            if (existing) {
                if (body) existing.comment = body;
                else st.comments = st.comments.filter((c) => c.id !== editing.commentId);
            }
        } else if (body) {
            st.comments.push({
                id: st.nextId++,
                worktree: editing.worktree,
                worktreeName: editing.worktreeName,
                path: editing.path,
                side: editing.side,
                lineStart: editing.lineStart,
                lineEnd: editing.lineEnd,
                lines: editing.lines,
                comment: body,
            });
            st.message = `Comment added at ${editing.path}:${editing.lineStart}`;
        }
        closeEditor();
    }

    function closeEditor(): void {
        vimBuf.mode = "insert";
        vimBuf.insertBase = null;
        st.editing = null;
        st.pending = "";
        st.focus = "diff";
        native.act("pluginFieldMode", { normal: false });
        native.act("pluginFieldBlur", {});
        native.act("blurComposer", {});
        fire();
    }

    function deleteCommentAtCursor(): void {
        const file = currentFile();
        const line = currentLine();
        if (!file || !line) return;
        const comment = commentOnLine(file, line);
        if (!comment) {
            st.message = "No comment on this line";
            fire();
            return;
        }
        st.comments = st.comments.filter((c) => c.id !== comment.id);
        st.message = `Comment deleted at ${comment.path}:${comment.lineStart}`;
        fire();
    }

    function flush(close: boolean): void {
        if (st.comments.length === 0) {
            st.message = "No comments to flush";
            fire();
            return;
        }
        const text = formatReview(native.state().task, st.comments);
        const count = st.comments.length;
        System.CopyText(text);
        st.comments = [];
        st.editing = null;
        st.visualAnchor = null;
        native.act("pluginFieldBlur", {});
        native.act("blurComposer", {});
        st.message = `Flushed ${count} comment(s) to clipboard`;
        if (close) native.act("closePanel", { id: "task" });
        fire();
    }

    function abort(close: boolean): void {
        const count = st.comments.length;
        st.comments = [];
        st.editing = null;
        st.visualAnchor = null;
        native.act("pluginFieldBlur", {});
        native.act("blurComposer", {});
        st.message = count > 0 ? `Discarded ${count} comment(s)` : "";
        if (close) native.act("closePanel", { id: "task" });
        fire();
    }

    async function jumpDefinition(): Promise<void> {
        const file = currentFile();
        const line = currentLine();
        if (!file || !line) return;
        let word = wordAt(line.text, st.col);
        const keywords = new Set(["pub", "import", "fn", "let", "const", "var", "function", "struct", "enum", "impl", "trait", "type", "class", "def", "export", "async", "unsafe", "static", "mut", "use", "mod"]);
        if (word && keywords.has(word)) {
            const rest = line.text.slice(Math.max(0, st.col + word.length));
            const next = /[A-Za-z_$][A-Za-z0-9_$]*/.exec(rest);
            if (next) word = next[0];
        }
        if (!word) {
            st.message = "No symbol under cursor";
            fire();
            return;
        }
        const task = native.state().task;
        const dirs = task && task.worktrees.length > 0 ? task.worktrees.map((w) => w.path) : [file.worktree];
        st.message = `Finding definition of ${word}...`;
        fire();
        const res = await native.definitions(dirs, word);
        if (res.matches.length === 0) {
            st.message = `No definition found for ${word}`;
            fire();
            return;
        }
        const match = res.matches[0];
        pushJump();
        let wt = findWorktree(match.worktree);
        if (!wt) {
            const name = match.worktree.split("/").pop() || match.worktree;
            wt = { path: match.worktree, name, ok: true, error: null, branch: null, files: [] };
            st.worktrees.push(wt);
        }
        let target = wt.files.find((f) => f.path === match.path);
        let index = target ? target.lines.findIndex((l) => (l.newNo ?? l.oldNo) === match.line) : -1;
        if (!target || index < 0) {
            const read = await native.readFile(match.worktree, match.path);
            if (!read.ok || read.text === null) {
                st.message = `Could not open ${match.path}: ${read.error || "unreadable"}`;
                fire();
                return;
            }
            const textLines = read.text.split("\n");
            if (textLines.length > 0 && textLines[textLines.length - 1] === "") textLines.pop();
            const synthetic: ReviewFile = {
                worktree: match.worktree,
                worktreeName: wt.name,
                path: match.path,
                status: "modified",
                additions: 0,
                deletions: 0,
                lines: textLines.map((text, i) => ({
                    kind: "context" as LineKind,
                    oldNo: null,
                    newNo: i + 1,
                    text,
                    hunk: 0,
                })),
                hunks: [{ header: "@@ file @@" }],
                synthetic: true,
            };
            if (target) {
                const at = wt.files.indexOf(target);
                wt.files[at] = synthetic;
            } else {
                wt.files.push(synthetic);
            }
            target = synthetic;
            index = Math.max(0, Math.min(match.line - 1, synthetic.lines.length - 1));
        }
        expandAncestors(match.worktree, match.path);
        st.selected = { worktree: match.worktree, path: match.path };
        st.line = index;
        st.col = 0;
        st.visualAnchor = null;
        st.pending = "";
        st.focus = "diff";
        syncFileCursor();
        st.message = `Jumped to definition of ${word} at ${match.path}:${match.line}`;
        native.act("blurComposer", {});
        revealCursor();
        fire();
    }

    function refreshReview(): void {
        native.act("refreshTask", {});
        st.loadedKey = "";
        st.message = "Refreshing...";
    }

    function reviewPending(key: string, shifted: boolean): void {
        const k = key.toLowerCase();
        if (k === "c" && (shifted || key === "C")) {
            flush(false);
            return;
        }
        if (k === "c") {
            editOrCreateCommentAtCursor();
            return;
        }
        if (k === "d" && !shifted) {
            deleteCommentAtCursor();
            return;
        }
        if (k === "r") {
            refreshReview();
            return;
        }
        if (k === "l") {
            st.layout = st.layout === "unified" ? "split" : "unified";
            return;
        }
        if (k === "h") {
            st.highlight = !st.highlight;
            return;
        }
        if (k === "o") {
            if (st.focus === "diff") jumpHistory(-1);
            return;
        }
        if (k === "i") {
            if (st.focus === "diff") jumpHistory(1);
            return;
        }
    }

    function handlePendingKey(key: string, shifted: boolean): boolean {
        const lower = key.toLowerCase();
        if (st.pending === "w") {
            st.pending = "";
            if (lower === "h" || key === "ArrowLeft") setFocus("files");
            else if (lower === "l" || key === "ArrowRight") setFocus("diff");
            else if (lower === "w") toggleFocus();
            else fire();
            return true;
        }
        if (st.pending === " ") {
            st.pending = "";
            if (lower === "b") {
                toggleFocus();
                return true;
            }
            if (lower === "r") {
                st.pending = " r";
                fire();
                return true;
            }
            fire();
            return true;
        }
        if (st.pending === " r" || st.pending === "r") {
            st.pending = "";
            reviewPending(key, shifted);
            fire();
            return true;
        }
        if (st.pending === "g") {
            st.pending = "";
            if (lower === "g") {
                if (st.focus === "files") st.fileCursor = 0;
                else {
                    st.line = 0;
                    st.col = 0;
                }
                fire();
                return true;
            }
            if (lower === "d" && st.focus === "diff") {
                void jumpDefinition();
                return true;
            }
            fire();
            return true;
        }
        if (st.pending === "[" || st.pending === "]") {
            const dir = st.pending === "]" ? 1 : -1;
            st.pending = "";
            if (lower === "c" && st.focus === "diff") nextHunk(dir);
            fire();
            return true;
        }
        return false;
    }

    function handleFilesKey(key: string, shifted: boolean): boolean {
        const lower = key.toLowerCase();
        if (lower === "j" || key === "ArrowDown") {
            moveFileCursor(shifted ? 10 : 1);
            fire();
            return true;
        }
        if (lower === "k" || key === "ArrowUp") {
            moveFileCursor(shifted ? -10 : -1);
            fire();
            return true;
        }
        if (key === "G" || (key === "g" && shifted)) {
            const rows = treeRows();
            st.fileCursor = Math.max(0, rows.length - 1);
            fire();
            return true;
        }
        if (key === "g") {
            st.pending = "g";
            fire();
            return true;
        }
        if (key === "Enter") {
            openFileAtCursor();
            return true;
        }
        if (key === "h" || key === "ArrowLeft") {
            collapseAtCursor();
            fire();
            return true;
        }
        if (key === "l" || key === "ArrowRight") {
            expandAtCursor();
            fire();
            return true;
        }
        return false;
    }

    function handleDiffKey(key: string, shifted: boolean): boolean {
        if (key === "G" || (key === "g" && shifted)) {
            const file = currentFile();
            if (file) {
                st.line = Math.max(0, file.lines.length - 1);
                st.col = 0;
            }
            fire();
            return true;
        }
        if (key === "g") {
            st.pending = "g";
            fire();
            return true;
        }
        if (key === "[" || key === "]") {
            st.pending = key;
            fire();
            return true;
        }
        if (key === "j" || key === "ArrowDown") {
            moveLine(shifted ? 10 : 1);
            fire();
            return true;
        }
        if (key === "k" || key === "ArrowUp") {
            moveLine(shifted ? -10 : -1);
            fire();
            return true;
        }
        if (key === "h" || key === "ArrowLeft") {
            st.col = Math.max(0, st.col - 1);
            fire();
            return true;
        }
        if (key === "l" || key === "ArrowRight") {
            const line = currentLine();
            st.col = line ? clampCol(line.text, st.col + 1) : 0;
            fire();
            return true;
        }
        if (key === "w") {
            const line = currentLine();
            if (line) {
                let at = st.col + 1;
                while (at < line.text.length && !isWordChar(line.text[at])) at++;
                st.col = clampCol(line.text, at);
            }
            fire();
            return true;
        }
        if (key === "b") {
            const line = currentLine();
            if (line) {
                let at = st.col - 1;
                while (at > 0 && !isWordChar(line.text[at])) at--;
                while (at > 0 && isWordChar(line.text[at - 1])) at--;
                st.col = clampCol(line.text, at);
            }
            fire();
            return true;
        }
        if (key === "0") {
            st.col = 0;
            fire();
            return true;
        }
        if (key === "^") {
            const line = currentLine();
            if (line) {
                const m = /\S/.exec(line.text);
                st.col = m ? m.index : 0;
            }
            fire();
            return true;
        }
        if (key === "$") {
            const line = currentLine();
            st.col = line ? clampCol(line.text, line.text.length) : 0;
            fire();
            return true;
        }
        if (key === "v" || key === "V" || (key === "v" && shifted)) {
            st.visualAnchor = st.visualAnchor === null ? st.line : null;
            st.message = st.visualAnchor === null ? "" : "-- VISUAL --";
            fire();
            return true;
        }
        if (key === "C" || (key === "c" && shifted)) {
            flush(false);
            return true;
        }
        if (key === "c") {
            editOrCreateCommentAtCursor();
            return true;
        }
        if (key === "d") {
            deleteCommentAtCursor();
            return true;
        }
        return false;
    }

    function handleKey(ev: ComposerKeyEvent): boolean {
        const key = ev.key;
        if (st.editing) {
            if (key === "Escape") {
                closeEditor();
                return true;
            }
            return false;
        }
        const lower = key.toLowerCase();
        const ctrl = ev.ctrl;
        const alt = ev.alt;
        const meta = ev.meta;
        const shifted = ev.shift;
        if (key === "Tab") {
            st.pending = "";
            moveFile(shifted ? -1 : 1);
            fire();
            return true;
        }
        if (ctrl && lower === "w" && st.pending !== "w") {
            st.pending = "w";
            fire();
            return true;
        }
        if (st.pending !== "" && handlePendingKey(key, shifted)) return true;
        if (ctrl && lower === "d") {
            if (st.focus === "files") moveFileCursor(10);
            else moveLine(10);
            fire();
            return true;
        }
        if (ctrl && lower === "u") {
            if (st.focus === "files") moveFileCursor(-10);
            else moveLine(-10);
            fire();
            return true;
        }
        if (ctrl && lower === "o") {
            if (st.focus === "diff") jumpHistory(-1);
            fire();
            return true;
        }
        if (alt && lower === "i") {
            if (st.focus === "diff") jumpHistory(1);
            fire();
            return true;
        }
        if (ctrl || alt || meta) return false;
        if (key === "?") {
            st.message = "Tab/S-Tab next/previous file · C-w h/l or Space b switch pane · files: j/k gg/G C-d/u, h/l collapse/expand, Enter open · diff: j/k gg/G v c add/edit d gd []c · r or Space r: c/d/C/r/l/h/o/i · q abort · Q submit";
            fire();
            return true;
        }
        if (key === "Escape") {
            if (st.pending === "" && st.visualAnchor === null && st.message === "" && st.focus === "diff") return false;
            st.pending = "";
            st.visualAnchor = null;
            st.message = "";
            st.focus = "diff";
            fire();
            return true;
        }
        if (key === "Q" || (key === "q" && shifted)) {
            flush(true);
            return true;
        }
        if (key === "q") {
            abort(true);
            return true;
        }
        if (key === "R" || (lower === "r" && shifted)) {
            refreshReview();
            fire();
            return true;
        }
        if (key === "r") {
            st.pending = "r";
            fire();
            return true;
        }
        if (key === " " || key === "Space") {
            st.pending = " ";
            fire();
            return true;
        }
        return st.focus === "files" ? handleFilesKey(key, shifted) : handleDiffKey(key, shifted);
    }

    extra.OnPanelKey((ev) => {
        const before = cursorPosition();
        const handled = handleKey(ev);
        if (cursorPosition() !== before) revealCursor();
        return handled;
    });

    void task.spawn(async () => {
        while (!task.signal.aborted) {
            await task.wait(1);
            const state = native.state();
            if (state.panel !== "task") continue;
            const current = state.task || null;
            if (!current || current.worktrees.length === 0) continue;
            await pollRefresh(current);
        }
    });

    function lineRange(at: { path: string; lineStart: number; lineEnd: number }): string {
        return `${at.path}:${at.lineStart}${at.lineEnd !== at.lineStart ? `-${at.lineEnd}` : ""}`;
    }

    function removeComment(comment: ReviewComment): void {
        st.comments = st.comments.filter((c) => c.id !== comment.id);
        if (st.editing && st.editing.commentId === comment.id) {
            st.editing = null;
            native.act("pluginFieldBlur", {});
        }
        fire();
    }

    function renderCard(key: string, maxW: number, border: Color, title: string, buttons: UiNode[], body: (UiNode | null)[]): UiNode {
        const card = { key, w: "full", minW: 0, shrink: true, px: 12, py: 10, gap: 8, radius: 8, fill: "surface-1", border, borderWidth: 1, shadow: "raised" } as const;
        return ui.col({ key: `${key}-slot`, w: "full", maxW, minW: 0, pl: 100, pr: 16, my: 4 }, [
            ui.col(card, [
                ui.row({ w: "full", minW: 0, gap: 8, align: "center" }, [
                    ui.text(title, { ...T_SMALL, grow: 1, shrink: true, minW: 0, truncate: true }),
                    ...buttons,
                ]),
                ...body,
            ]),
        ]);
    }

    function renderEditor(view: View, key: string): UiNode[] {
        return [
            ui.text(vimLabel(), { ...T_FAINT, mono: true }),
            ui.field({
                editor,
                key: `${key}-field`,
                w: "full",
                multiline: true,
                mono: true,
                placeholder: vimBuf.mode === "normal" ? "NORMAL · Enter: save · Esc: discard · i: edit" : "Write feedback… (Esc: normal · Mod+Enter: save)",
                keys: ["Escape", "Mod+Enter", "Any", "Tab", "Shift+Tab"],
                onKey: view.Handler((ev: UiEvent) => handleEditorKey(ev)),
            }),
        ];
    }

    function renderCommentCard(view: View, comment: ReviewComment, key: string, maxW: number): UiNode {
        const button = (label: string, press: () => void): UiNode =>
            ui.box({ role: "button", px: 8, py: 3, radius: 5, hover: "surface-hover", cursor: "pointer", onPress: view.Handler(press) }, [ui.text(label, T_SMALL)]);
        const isEditing = st.editing !== null && st.editing.commentId === comment.id;
        return renderCard(
            key,
            maxW,
            "border-base",
            `Comment ${comment.id} · ${lineRange(comment)}`,
            [button("Edit", () => editComment(comment)), button("Delete", () => removeComment(comment))],
            isEditing ? renderEditor(view, key) : [ui.markdown({ source: comment.comment, w: "full", size: "normal", color: "text-chrome" })],
        );
    }

    function renderNewEditor(view: View, editing: Editing, key: string, maxW: number): UiNode {
        return renderCard(key, maxW, "accent", `New comment · ${lineRange(editing)}`, [], renderEditor(view, key));
    }

    function lineFill(line: DiffLine, selected: boolean): Color | undefined {
        if (selected) return "surface-selected";
        if (!st.highlight || line.kind === "context") return undefined;
        return line.kind === "add" ? "status-success-bg" : "status-danger-bg";
    }

    function renderLineNumber(num: number | null, w: number, key?: string): UiNode {
        return ui.text(num !== null ? String(num) : "", {
            key,
            w,
            size: 12,
            color: "text-weaker",
            mono: true,
            tabular: true,
            lineHeight: 24,
            noWrap: true,
            textAlign: "end",
        });
    }

    function renderMarker(line: DiffLine, w: number, key?: string): UiNode {
        const marker = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
        const color: Color = line.kind === "add" ? "status-success" : line.kind === "del" ? "status-danger" : "text-weaker";
        return ui.text(marker, { key, w, size: 12, color, mono: true });
    }

    function renderCommentPin(view: View, file: ReviewFile, index: number, key?: string): UiNode {
        const commented = commentOnLine(file, file.lines[index]) !== undefined;
        const press = (): void => {
            st.line = index;
            st.col = clampCol(file.lines[index].text, st.col);
            st.visualAnchor = null;
            editOrCreateCommentAtCursor();
        };
        return ui.box(
            { key, w: 22, h: 22, center: true, radius: 5, role: "button", label: "Add comment", hover: "surface-hover", cursor: "pointer", onPress: view.Handler(press) },
            [ui.text(commented ? "●" : "+", { size: 13, color: commented ? "text-interactive" : "text-weaker" })],
        );
    }

    function renderHunk(file: ReviewFile, hunk: number, key: string): UiNode {
        const header = file.hunks[hunk] ? file.hunks[hunk].header : "";
        return ui.row({ key, w: "full", h: HUNK_H, px: 12, align: "center", fill: "surface-1" }, [
            ui.text(header, { ...T_MONO_SMALL, truncate: true, color: "text-weak" }),
        ]);
    }

    function renderCode(file: ReviewFile, index: number, key: string): UiNode {
        const props = { key, ...T_MONO, grow: 1, shrink: true, minW: 0, noWrap: true } as const;
        const styled = st.highlight ? styledLines(file)[index] : null;
        return styled ? ui.rich(styled, props) : ui.text(file.lines[index].text, props);
    }

    function renderDiff(view: View, file: ReviewFile, viewportWidth: number): UiNode {
        const children: UiNode[] = [];
        const [from, to] = selectedRange();
        let lastHunk = -2;
        file.lines.forEach((line, i) => {
            if (line.hunk !== lastHunk) {
                lastHunk = line.hunk;
                children.push(renderHunk(file, line.hunk, `hunk-${i}`));
            }
            children.push(
                ui.row(
                    {
                        key: `line-${i}`,
                        w: "full",
                        h: LINE_H,
                        px: 4,
                        gap: 6,
                        align: "center",
                        fill: lineFill(line, i >= from && i <= to),
                        hover: "surface-hover",
                        hoverTransition: "instant",
                        onPress: view.Handler(() => {
                            selectLine(i, 0);
                            fire();
                        }),
                    },
                    [
                        renderLineNumber(line.oldNo, 40, `old-${i}`),
                        renderLineNumber(line.newNo, 40, `new-${i}`),
                        renderMarker(line, 16, `mark-${i}`),
                        renderCommentPin(view, file, i, `comment-pin-${i}`),
                        renderCode(file, i, `code-${i}`),
                    ],
                ),
            );
            const comment = commentOnLine(file, line);
            if (comment) children.push(renderCommentCard(view, comment, `comment-${comment.id}-${i}`, viewportWidth));
            else if (st.editing && isEditingNewAt(file, line, i)) children.push(renderNewEditor(view, st.editing, `editor-inline-new-${i}`, viewportWidth));
        });
        return ui.col({ key: "review-file-lines", w: "full", gap: 0 }, children);
    }

    function commentsOnLine(file: ReviewFile, line: DiffLine): ReviewComment[] {
        const side = lineSide(line);
        const num = lineNumber(line, side);
        if (num === null) return [];
        return st.comments.filter(
            (c) => c.worktree === file.worktree && c.path === file.path && c.side === side && num >= c.lineStart && num <= c.lineEnd,
        );
    }

    function isEditingNewAt(file: ReviewFile, line: DiffLine, index: number): boolean {
        if (!st.editing || st.editing.commentId !== null) return false;
        if (st.editing.worktree !== file.worktree || st.editing.path !== file.path) return false;
        const side = lineSide(line);
        const num = lineNumber(line, side);
        if (st.editing.side !== side || num === null) return false;
        if (num < st.editing.lineStart || num > st.editing.lineEnd) return false;
        return index === st.line;
    }

    function renderSplitDiff(view: View, file: ReviewFile, viewportWidth: number): UiNode {
        const rows = buildSplitRows(file);
        const children: UiNode[] = [];
        const [from, to] = selectedRange();
        let lastHunk = -2;
        const cell = (side: Side, line: DiffLine | null, index: number | null, rowKey: string): UiNode => {
            if (!line || index === null) return ui.row({ key: `${rowKey}-${side}-empty`, grow: 1, minW: 0, h: LINE_H }, []);
            return ui.row(
                {
                    key: `${rowKey}-${side}`,
                    grow: 1,
                    minW: 0,
                    h: LINE_H,
                    px: 4,
                    gap: 6,
                    align: "center",
                    fill: lineFill(line, index >= from && index <= to),
                    hover: "surface-hover",
                    hoverTransition: "instant",
                    onPress: view.Handler(() => {
                        selectLine(index, 0);
                        fire();
                    }),
                },
                [
                    renderLineNumber(lineNumber(line, side), 36),
                    renderCommentPin(view, file, index),
                    renderMarker(line, 14),
                    renderCode(file, index, `${rowKey}-${side}-code`),
                ],
            );
        };
        for (let r = 0; r < rows.length; r++) {
            const row = rows[r];
            const anchor = row.left || row.right;
            if (!anchor) continue;
            if (anchor.hunk !== lastHunk) {
                lastHunk = anchor.hunk;
                children.push(renderHunk(file, anchor.hunk, `split-hunk-${r}`));
            }
            const selected = [row.leftIndex, row.rightIndex].some((index) => index !== null && index >= from && index <= to);
            children.push(
                ui.row(
                    {
                        key: `split-row-${r}`,
                        w: "full",
                        h: LINE_H,
                        gap: 0,
                        align: "center",
                        fill: selected ? "surface-selected" : undefined,
                    },
                    [cell("old", row.left, row.leftIndex, `split-${r}`), ui.box({ key: `split-div-${r}`, w: 1, h: LINE_H, fill: "border-base" }), cell("new", row.right, row.rightIndex, `split-${r}`)],
                ),
            );
            const seen = new Set<number>();
            const seenLines = new Set<number>();
            for (const [line, index] of [
                [row.left, row.leftIndex] as [DiffLine | null, number | null],
                [row.right, row.rightIndex] as [DiffLine | null, number | null],
            ]) {
                if (!line || index === null || seenLines.has(index)) continue;
                seenLines.add(index);
                for (const comment of commentsOnLine(file, line)) {
                    if (seen.has(comment.id)) continue;
                    seen.add(comment.id);
                    children.push(renderCommentCard(view, comment, `split-comment-${comment.id}-${r}`, viewportWidth));
                }
                if (isEditingNewAt(file, line, index) && st.editing) {
                    children.push(renderNewEditor(view, st.editing, `split-editor-new-${r}-${index}`, viewportWidth));
                }
            }
        }
        return ui.col({ key: "review-file-lines-split", w: "full", gap: 0 }, children);
    }

    function renderHeader(view: View, task: CubbyTask | null): UiNode {
        const fileCount = st.worktrees.reduce((n, w) => n + w.files.length, 0);
        const additions = st.worktrees.reduce((n, w) => n + w.files.reduce((a, f) => a + f.additions, 0), 0);
        const deletions = st.worktrees.reduce((n, w) => n + w.files.reduce((a, f) => a + f.deletions, 0), 0);
        const title = task ? `Task Review · ${task.topic}` : "Task Review";
        const subtitle = task
            ? `${task.branch} · ${task.worktrees.length} worktree(s) · ${fileCount} file(s) · +${additions} -${deletions}`
            : "No tmt task selected for this session";
        const chip = (key: string, label: string, fn: () => void, active = false): UiNode =>
            ui.row(
                {
                    key,
                    role: "button",
                    label,
                    h: FILE_ROW_H,
                    px: 10,
                    align: "center",
                    radius: 6,
                    fill: active ? "surface-selected" : undefined,
                    hover: "surface-hover",
                    hoverTransition: "instant",
                    cursor: "pointer",
                    onPress: view.Handler(() => {
                        native.act("blurComposer", {});
                        fn();
                    }),
                },
                [ui.text(label, { size: 13, weight: active ? "medium" : "regular", color: active ? "text-strong" : "text-chrome" })],
            );
        return ui.frame(
            {
                key: "task-review-header",
                direction: "col",
                w: "full",
                px: 16,
                py: 12,
                gap: 8,
                borderSides: [0, 0, 1, 0],
                border: "border-base",
                fill: "bg-base",
            },
            [
                ui.col({ w: "full", gap: 2 }, [
                    ui.text(title, { ...T_TITLE, truncate: true }),
                    ui.text(subtitle, { ...T_SMALL, truncate: true }),
                ]),
                ui.row({ w: "full", gap: 8, align: "center", wrap: true }, [
                    ui.segmented({
                        key: "mode-toggle",
                        value: st.mode,
                        items: [
                            { id: "working", label: "Working" },
                            { id: "branch", label: "Branch" },
                        ],
                        onChange: view.Handler((ev: UiEvent) => {
                            const next = ev.value === "branch" ? "branch" : "working";
                            if (next === st.mode) return;
                            native.act("blurComposer", {});
                            st.mode = next;
                            st.loadedKey = "";
                            st.message = "";
                            fire();
                        }),
                    }),
                    ui.segmented({
                        key: "layout-toggle",
                        value: st.layout,
                        items: [
                            { id: "unified", label: "Unified" },
                            { id: "split", label: "Split" },
                        ],
                        onChange: view.Handler((ev: UiEvent) => {
                            const next = ev.value === "split" ? "split" : "unified";
                            if (next === st.layout) return;
                            native.act("blurComposer", {});
                            st.layout = next;
                            fire();
                        }),
                    }),
                    chip("highlight-toggle", st.highlight ? "Highlight" : "Plain", () => {
                        st.highlight = !st.highlight;
                        fire();
                    }, st.highlight),
                ]),
                st.message ? ui.text(st.message, { key: "task-review-message", ...T_SMALL, wrap: true }) : null,
            ],
        );
    }

    function pressRow(row: TreeRow): void {
        native.act("blurComposer", {});
        if (row.kind === "file") {
            selectFile(row.worktree, row.path);
            return;
        }
        st.focus = "files";
        placeCursor(row);
        if (row.expandable) setCollapsed(row.worktree, row.path, !row.collapsed);
        fire();
    }

    function renderChevron(row: TreeRow): UiNode {
        return ui.box({ w: 16, h: FILE_ROW_H, center: true, shrink: false }, [
            row.expandable ? ui.icon(row.collapsed ? "chevron-right" : "chevron-down", { size: 12, color: "icon-weak" }) : null,
        ]);
    }

    function renderCount(text: string, color: Color): UiNode {
        return ui.text(text, { size: 12, color, tabular: true, noWrap: true, shrink: false });
    }

    function renderRepoRow(view: View, row: TreeRow, wt: ReviewWorktree, focused: boolean, first: boolean): UiNode {
        const active = row.collapsed && st.selected !== null && st.selected.worktree === wt.path;
        return ui.col(
            {
                key: rowKey(row),
                w: "full",
                pr: 8,
                py: 4,
                mt: first ? 0 : 10,
                mb: 2,
                fill: focused ? "accent-subtle" : active ? "surface-selected" : "surface-2",
                radius: 6,
                role: "button",
                label: row.expandable ? `${row.collapsed ? "Expand" : "Collapse"} ${wt.name}` : wt.name,
                hover: "surface-hover",
                hoverTransition: "instant",
                cursor: "pointer",
                onPress: view.Handler(() => pressRow(row)),
            },
            [
                ui.row({ w: "full", gap: 4, align: "center" }, [
                    renderChevron(row),
                    ui.icon("cube", { size: 14, color: "icon-strong" }),
                    ui.text(wt.name, { size: 14, weight: "semibold", color: "text-strong", grow: 1, shrink: true, minW: 0, truncate: true }),
                    renderCount(`${wt.files.length} file${wt.files.length === 1 ? "" : "s"}`, "text-weak"),
                ]),
                wt.branch ? ui.text(wt.branch, { ...T_FAINT, pl: 38, truncate: true }) : null,
            ],
        );
    }

    function renderTreeRow(view: View, row: TreeRow, focused: boolean): UiNode {
        const file = row.file;
        const active = file !== null && st.selected !== null && st.selected.worktree === row.worktree && st.selected.path === row.path;
        const guides = Array.from({ length: row.depth }, (_, i) =>
            ui.row({ key: `guide-${i}`, w: TREE_INDENT, h: FILE_ROW_H, pl: 8, shrink: false }, [ui.box({ w: 1, h: FILE_ROW_H, fill: "border-strong" })]),
        );
        const mark = file ? statusMark(file) : null;
        const comments = file ? commentsFor(file).length : 0;
        return ui.row(
            {
                key: rowKey(row),
                w: "full",
                h: FILE_ROW_H,
                pr: 8,
                gap: 0,
                align: "center",
                radius: 6,
                fill: focused ? "accent-subtle" : active ? "surface-selected" : undefined,
                role: "button",
                label: file ? row.name : `${row.collapsed ? "Expand" : "Collapse"} ${row.name}`,
                hover: "surface-hover",
                hoverTransition: "instant",
                cursor: "pointer",
                onPress: view.Handler(() => pressRow(row)),
            },
            [
                ...guides,
                file ? null : renderChevron(row),
                ui.box({ w: 18, h: FILE_ROW_H, center: true, shrink: false }, [
                    mark ? ui.text(mark.letter, { size: 12, weight: "bold", mono: true, color: mark.color }) : ui.icon("folder", { size: 14, color: "icon-base" }),
                ]),
                ui.text(row.name, {
                    size: 13,
                    weight: file ? "regular" : "medium",
                    color: active || focused ? "text-strong" : file ? "text-chrome" : "text-muted",
                    pl: 4,
                    grow: 1,
                    shrink: true,
                    minW: 0,
                    truncate: true,
                }),
                file
                    ? ui.row({ gap: 6, align: "center", shrink: false }, [
                          comments > 0 ? renderCount(`●${comments}`, "text-interactive") : null,
                          file.additions > 0 ? renderCount(`+${file.additions}`, "status-success") : null,
                          file.deletions > 0 ? renderCount(`-${file.deletions}`, "status-danger") : null,
                      ])
                    : null,
            ],
        );
    }

    function sidebarWidth(panelWidth: number): number {
        return Math.max(220, Math.min(380, Math.round(panelWidth * 0.25)));
    }

    function renderSidebar(view: View, panelWidth: number): UiNode {
        const nodes: UiNode[] = [];
        treeRows().forEach((row, i) => {
            const focused = st.focus === "files" && i === st.fileCursor;
            if (row.kind !== "repo") {
                nodes.push(renderTreeRow(view, row, focused));
                return;
            }
            const wt = findWorktree(row.worktree);
            if (!wt) return;
            nodes.push(renderRepoRow(view, row, wt, focused, i === 0));
            if (!wt.ok) nodes.push(ui.text(wt.error || "Failed to read changes", { ...T_SMALL, color: "status-danger", px: 8, py: 6, wrap: true }));
            else if (wt.files.length === 0) nodes.push(ui.text("No changes", { ...T_FAINT, pl: 38, py: 4 }));
        });
        return ui.frame(
            {
                key: "task-review-sidebar",
                direction: "col",
                w: sidebarWidth(panelWidth),
                h: "full",
                minH: 0,
                scrollY: true,
                borderSides: [0, 1, 0, 0],
                border: st.focus === "files" ? "accent" : "border-base",
                fill: "bg-weak",
                px: 6,
                py: 6,
                gap: 0,
            },
            nodes,
        );
    }

    function renderFileHeader(file: ReviewFile): UiNode {
        const mark = statusMark(file);
        return ui.frame(
            {
                key: "task-review-file-header",
                direction: "row",
                w: "full",
                h: FILE_HEADER_H,
                px: 16,
                gap: 8,
                align: "center",
                borderSides: [0, 0, 1, 0],
                border: st.focus === "diff" ? "accent" : "border-base",
                fill: "bg-base",
            },
            [
                ui.text(mark.letter, { size: 12, weight: "bold", mono: true, color: mark.color, w: 14, textAlign: "center" }),
                ui.text(file.path, { ...T_MED, grow: 1, shrink: true, minW: 0, truncate: true }),
                ui.text(file.worktreeName, { ...T_FAINT, truncate: true, shrink: true }),
                file.additions + file.deletions > 0
                    ? ui.text(`+${file.additions}`, { w: 42, size: 12, color: "status-success", tabular: true, textAlign: "end", noWrap: true })
                    : null,
                file.additions + file.deletions > 0
                    ? ui.text(`-${file.deletions}`, { w: 42, size: 12, color: "status-danger", tabular: true, textAlign: "end", noWrap: true })
                    : null,
            ],
        );
    }

    function renderEmpty(task: CubbyTask | null): UiNode {
        let text = "Open a session inside a tmt task to review its worktrees.";
        if (!task) text = "No tmt task selected for this session. Press leader shift G to select one.";
        else if (st.loading) text = "Loading task changes…";
        else if (st.error) text = st.error;
        else if (task.worktrees.length === 0) text = "This task has no git worktrees.";
        else text = "No uncommitted changes across this task's worktrees.";
        return ui.col({ key: "task-review-empty", w: "full", grow: 1, center: true, px: 24 }, [
            ui.text(text, { ...T_BODY_MUTED, wrap: true, textAlign: "center" }),
        ]);
    }

    ctx.AddPanel({
        id: "task",
        title: "Task Review",
        icon: "review",
        render(view: View, props: PanelProps): UiNode {
            changed.Version();
            const state = native.state();
            const task = state.task || null;
            void load(task);
            const file = currentFile();
            const panelWidth = typeof props.width === "number" && props.width > 0 ? props.width : 640;
            const diffWidth = Math.max(0, panelWidth - sidebarWidth(panelWidth));
            const body =
                !task || task.worktrees.length === 0 || st.worktrees.length === 0
                    ? renderEmpty(task)
                    : file
                      ? ui.col({ key: `task-review-view-${file.worktree}-${file.path}`, w: "full", grow: 1, minH: 0, minW: 0 }, [
                            renderFileHeader(file),
                            ui.col({ key: "task-review-diff-scroll", w: "full", grow: 1, minH: 0, scrollY: true, scrollX: true, px: 0, py: 0 }, [
                                st.layout === "split" ? renderSplitDiff(view, file, diffWidth) : renderDiff(view, file, diffWidth),
                            ]),
                        ])
                      : renderEmpty(task);
            return ui.col(
                {
                    key: "task-review-root",
                    w: "full",
                    h: "full",
                    gap: 0,
                    focusable: true,
                    onPress: view.Handler(() => {
                        native.act("blurComposer", {});
                    }),
                },
                [
                    renderHeader(view, task),
                    ui.row({ key: "task-review-body", w: "full", grow: 1, minH: 0 }, [
                        renderSidebar(view, panelWidth),
                        ui.col({ key: "task-review-diff", grow: 1, minH: 0, minW: 0 }, [body]),
                    ]),
                ],
            );
        },
    });
});
