import native from "@cubby/native";
import { formatReview } from "./feedback";
import type { ReviewComment } from "./feedback";
import { lineNumber, lineSide } from "./patch";
import type { DiffLine, ReviewFile } from "./patch";
import { currentFile, currentLine, selectedRange, st } from "./state";
import type { ReviewWindow } from "./state";
import * as vim from "./vim";

export const vimBuf = vim.create();

export function commentsFor(file: ReviewFile): ReviewComment[] {
    return st.comments.filter((c) => c.worktree === file.worktree && c.path === file.path);
}

export function commentOnLine(file: ReviewFile, line: DiffLine): ReviewComment | undefined {
    return commentsOnLine(file, line).at(-1);
}

export function editOrCreateCommentAtCursor(win: ReviewWindow): void {
    const file = currentFile();
    const line = currentLine();
    if (file && line) {
        const [a, b] = selectedRange();
        for (let i = a; i <= b; i++) {
            const l = file.lines[i];
            if (!l) continue;
            const existing = commentOnLine(file, l);
            if (existing) {
                editComment(win, existing);
                return;
            }
        }
    }
    openEditorForSelection(win);
}

function openEditorForSelection(win: ReviewWindow): void {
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
    win.fire();
}

export function editComment(win: ReviewWindow, comment: ReviewComment): void {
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
    win.fire();
}

function startEditor(text: string): void {
    vim.reset(vimBuf, text, text.length);
    native.act("pluginFieldMode", { normal: false });
    native.act("pluginField", { text, focus: true, selAnchor: text.length, selFocus: text.length });
}

export function vimLabel(): string {
    return vimBuf.mode === "normal" ? "NORMAL" : "INSERT";
}

export function handleEditorKey(win: ReviewWindow, ev: UiEvent): void {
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
        commitEditor(win, result.text);
        return;
    }
    if (result.kind === "cancel") {
        closeEditor(win);
        return;
    }
    if (result.kind === "sync") {
        const text = result.text;
        const cursor = Math.max(0, Math.min(result.cursor, text.length));
        const end = result.mode === "normal" && cursor < text.length && text[cursor] !== "\n" ? cursor + 1 : cursor;
        native.act("pluginFieldMode", { normal: result.mode === "normal" });
        native.act("pluginField", { text, focus: true, selAnchor: cursor, selFocus: end });
        win.fire();
    }
}

function commitEditor(win: ReviewWindow, text: string): void {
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
    closeEditor(win);
}

export function closeEditor(win: ReviewWindow): void {
    vimBuf.mode = "insert";
    vimBuf.insertBase = null;
    st.editing = null;
    st.pending = "";
    st.focus = "diff";
    native.act("pluginFieldMode", { normal: false });
    native.act("pluginFieldBlur", {});
    native.act("blurComposer", {});
    win.fire();
}

export function deleteCommentAtCursor(win: ReviewWindow): void {
    const file = currentFile();
    const line = currentLine();
    if (!file || !line) return;
    const comment = commentOnLine(file, line);
    if (!comment) {
        st.message = "No comment on this line";
        win.fire();
        return;
    }
    st.comments = st.comments.filter((c) => c.id !== comment.id);
    st.message = `Comment deleted at ${comment.path}:${comment.lineStart}`;
    win.fire();
}

export function flush(win: ReviewWindow, close: boolean): void {
    if (st.comments.length === 0) {
        st.message = "No comments to flush";
        win.fire();
        return;
    }
    const text = formatReview(native.state().task, st.comments);
    const count = st.comments.length;
    win.copyText(text);
    st.comments = [];
    st.editing = null;
    st.visualAnchor = null;
    native.act("pluginFieldBlur", {});
    native.act("blurComposer", {});
    st.message = `Flushed ${count} comment(s) to clipboard`;
    if (close) native.act("closePanel", { id: "task" });
    win.fire();
}

export function abort(win: ReviewWindow, close: boolean): void {
    const count = st.comments.length;
    st.comments = [];
    st.editing = null;
    st.visualAnchor = null;
    native.act("pluginFieldBlur", {});
    native.act("blurComposer", {});
    st.message = count > 0 ? `Discarded ${count} comment(s)` : "";
    if (close) native.act("closePanel", { id: "task" });
    win.fire();
}

export function lineRange(at: { path: string; lineStart: number; lineEnd: number }): string {
    return `${at.path}:${at.lineStart}${at.lineEnd !== at.lineStart ? `-${at.lineEnd}` : ""}`;
}

export function removeComment(win: ReviewWindow, comment: ReviewComment): void {
    st.comments = st.comments.filter((c) => c.id !== comment.id);
    if (st.editing && st.editing.commentId === comment.id) {
        st.editing = null;
        native.act("pluginFieldBlur", {});
    }
    win.fire();
}

export function commentsOnLine(file: ReviewFile, line: DiffLine): ReviewComment[] {
    const side = lineSide(line);
    const num = lineNumber(line, side);
    if (num === null) return [];
    return st.comments.filter(
        (c) => c.worktree === file.worktree && c.path === file.path && c.side === side && num >= c.lineStart && num <= c.lineEnd,
    );
}

export function isEditingNewAt(file: ReviewFile, line: DiffLine, index: number): boolean {
    if (!st.editing || st.editing.commentId !== null) return false;
    if (st.editing.worktree !== file.worktree || st.editing.path !== file.path) return false;
    const side = lineSide(line);
    const num = lineNumber(line, side);
    if (st.editing.side !== side || num === null) return false;
    if (num < st.editing.lineStart || num > st.editing.lineEnd) return false;
    return index === st.line;
}
