import native from "@cubby/native";
import { buildSplitRows } from "./patch";
import type { ReviewFile } from "./patch";
import { currentFile, st, treeRows } from "./state";
import type { Focus, ReviewWindow } from "./state";
import { dirKey, parentPath, rowKey } from "./tree";
import type { TreeRow } from "./tree";
import { clampCol } from "./words";

export function expandAncestors(worktree: string, path: string): void {
    let dir = path;
    while (dir !== "") {
        dir = parentPath(dir);
        st.collapsed.delete(dirKey(worktree, dir));
    }
}

export function cursorRow(): TreeRow | null {
    const rows = treeRows();
    return rows[Math.max(0, Math.min(st.fileCursor, rows.length - 1))] || null;
}

export function placeCursor(target: Pick<TreeRow, "kind" | "worktree" | "path"> | null): void {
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

export function setCollapsed(worktree: string, dir: string, collapse: boolean): void {
    const before = cursorRow();
    if (collapse) st.collapsed.add(dirKey(worktree, dir));
    else st.collapsed.delete(dirKey(worktree, dir));
    placeCursor(before);
}

function clampFileCursor(): void {
    st.fileCursor = Math.max(0, Math.min(st.fileCursor, treeRows().length - 1));
}

export function syncFileCursor(): void {
    placeCursor(st.selected ? { kind: "file", ...st.selected } : null);
}

export function ensureSelection(): void {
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

export function moveFileCursor(delta: number): void {
    const rows = treeRows();
    if (rows.length === 0) {
        st.fileCursor = 0;
        return;
    }
    st.fileCursor = Math.max(0, Math.min(st.fileCursor + delta, rows.length - 1));
    native.act("blurComposer", {});
}

export function setFocus(win: ReviewWindow, next: Focus): void {
    st.pending = "";
    if (st.focus !== next) {
        st.visualAnchor = null;
        if (st.message === "-- VISUAL --") st.message = "";
    }
    st.focus = next;
    if (next === "files") clampFileCursor();
    native.act("blurComposer", {});
    win.fire();
}

export function toggleFocus(win: ReviewWindow): void {
    setFocus(win, st.focus === "files" ? "diff" : "files");
}

export function selectFile(win: ReviewWindow, worktree: string, path: string): void {
    st.selected = { worktree, path };
    st.line = 0;
    st.col = 0;
    st.visualAnchor = null;
    st.pending = "";
    st.focus = "files";
    expandAncestors(worktree, path);
    syncFileCursor();
    native.act("blurComposer", {});
    win.fire();
}

export function moveFile(delta: 1 | -1): void {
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

export function collapseAtCursor(): void {
    const row = cursorRow();
    if (!row) return;
    if (row.expandable && !row.collapsed) setCollapsed(row.worktree, row.path, true);
    else if (row.kind !== "repo") setCollapsed(row.worktree, parentPath(row.path), true);
}

export function expandAtCursor(win: ReviewWindow): void {
    const row = cursorRow();
    if (!row) return;
    if (row.kind === "file") openFileAtCursor(win);
    else if (row.collapsed) setCollapsed(row.worktree, row.path, false);
}

function diffLineKey(file: ReviewFile): string {
    if (st.line === 0) return st.layout === "split" ? "split-hunk-0" : "hunk-0";
    if (st.layout !== "split") return `line-${st.line}`;
    return `split-row-${buildSplitRows(file).findIndex((row) => row.leftIndex === st.line || row.rightIndex === st.line)}`;
}

export function cursorPosition(): string {
    return [st.fileCursor, st.selected?.worktree, st.selected?.path, st.line].join("\u0000");
}

export function revealCursor(): void {
    const row = cursorRow();
    if (row) native.act("reveal", { scope: "task-review-sidebar", key: rowKey(row) });
    const file = currentFile();
    if (file) native.act("reveal", { scope: "task-review-diff-scroll", key: diffLineKey(file) });
}

export function openFileAtCursor(win: ReviewWindow): void {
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
        win.fire();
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
    win.fire();
}

export function selectLine(index: number, col: number | null = null): void {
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

export function moveLine(delta: number): void {
    const file = currentFile();
    if (!file) return;
    const next = Math.max(0, Math.min(st.line + delta, Math.max(0, file.lines.length - 1)));
    st.line = next;
    const line = file.lines[next];
    if (line) st.col = clampCol(line.text, st.col);
}

export function nextHunk(direction: number): void {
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
