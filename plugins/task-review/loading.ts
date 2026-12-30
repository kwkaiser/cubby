import native from "@cubby/native";
import { buildWorktrees, lineNumber, lineSide, worktreesSignature } from "./patch";
import type { ReviewWorktree } from "./patch";
import { cursorRow, ensureSelection, placeCursor, syncFileCursor } from "./selection";
import { currentFile, findWorktree, st } from "./state";
import type { Mode, ReviewWindow } from "./state";
import { clampCol } from "./words";

function taskKey(task: CubbyTask | null, mode: Mode): string {
    if (!task) return "";
    return `${task.dir}|${task.topic}|${task.worktrees.map((w) => w.path).join(",")}|${mode}`;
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

export async function load(win: ReviewWindow, task: CubbyTask | null): Promise<void> {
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
    win.fire();
}

export async function pollRefresh(win: ReviewWindow, task: CubbyTask): Promise<void> {
    if (win.polling || st.loading) return;
    const mode = st.mode;
    const key = taskKey(task, mode);
    if (st.loadedKey !== key) return;
    win.polling = true;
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
        win.fire();
    } catch {
    } finally {
        win.polling = false;
    }
}

export function refreshReview(): void {
    native.act("refreshTask", {});
    st.loadedKey = "";
    st.message = "Refreshing...";
}
