import { abort, closeEditor, deleteCommentAtCursor, editOrCreateCommentAtCursor, flush } from "./comments";
import { jumpDefinition, jumpHistory } from "./definitions";
import { refreshReview } from "./loading";
import { collapseAtCursor, expandAtCursor, moveFile, moveFileCursor, moveLine, nextHunk, openFileAtCursor, setFocus, toggleFocus } from "./selection";
import { currentFile, currentLine, st, treeRows } from "./state";
import type { ReviewWindow } from "./state";
import { clampCol, isWordChar } from "./words";

function reviewPending(win: ReviewWindow, key: string, shifted: boolean): void {
    const k = key.toLowerCase();
    if (k === "c" && (shifted || key === "C")) {
        flush(win, false);
        return;
    }
    if (k === "c") {
        editOrCreateCommentAtCursor(win);
        return;
    }
    if (k === "d" && !shifted) {
        deleteCommentAtCursor(win);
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

function handlePendingKey(win: ReviewWindow, key: string, shifted: boolean): boolean {
    const lower = key.toLowerCase();
    if (st.pending === "w") {
        st.pending = "";
        if (lower === "h" || key === "ArrowLeft") setFocus(win, "files");
        else if (lower === "l" || key === "ArrowRight") setFocus(win, "diff");
        else if (lower === "w") toggleFocus(win);
        else win.fire();
        return true;
    }
    if (st.pending === " ") {
        st.pending = "";
        if (lower === "b") {
            toggleFocus(win);
            return true;
        }
        if (lower === "r") {
            st.pending = " r";
            win.fire();
            return true;
        }
        win.fire();
        return true;
    }
    if (st.pending === " r" || st.pending === "r") {
        st.pending = "";
        reviewPending(win, key, shifted);
        win.fire();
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
            win.fire();
            return true;
        }
        if (lower === "d" && st.focus === "diff") {
            void jumpDefinition(win);
            return true;
        }
        win.fire();
        return true;
    }
    if (st.pending === "[" || st.pending === "]") {
        const dir = st.pending === "]" ? 1 : -1;
        st.pending = "";
        if (lower === "c" && st.focus === "diff") nextHunk(dir);
        win.fire();
        return true;
    }
    return false;
}

function handleFilesKey(win: ReviewWindow, key: string, shifted: boolean): boolean {
    const lower = key.toLowerCase();
    if (lower === "j" || key === "ArrowDown") {
        moveFileCursor(shifted ? 10 : 1);
        win.fire();
        return true;
    }
    if (lower === "k" || key === "ArrowUp") {
        moveFileCursor(shifted ? -10 : -1);
        win.fire();
        return true;
    }
    if (key === "G" || (key === "g" && shifted)) {
        const rows = treeRows();
        st.fileCursor = Math.max(0, rows.length - 1);
        win.fire();
        return true;
    }
    if (key === "g") {
        st.pending = "g";
        win.fire();
        return true;
    }
    if (key === "Enter") {
        openFileAtCursor(win);
        return true;
    }
    if (key === "h" || key === "ArrowLeft") {
        collapseAtCursor();
        win.fire();
        return true;
    }
    if (key === "l" || key === "ArrowRight") {
        expandAtCursor(win);
        win.fire();
        return true;
    }
    return false;
}

function handleDiffKey(win: ReviewWindow, key: string, shifted: boolean): boolean {
    if (key === "G" || (key === "g" && shifted)) {
        const file = currentFile();
        if (file) {
            st.line = Math.max(0, file.lines.length - 1);
            st.col = 0;
        }
        win.fire();
        return true;
    }
    if (key === "g") {
        st.pending = "g";
        win.fire();
        return true;
    }
    if (key === "[" || key === "]") {
        st.pending = key;
        win.fire();
        return true;
    }
    if (key === "j" || key === "ArrowDown") {
        moveLine(shifted ? 10 : 1);
        win.fire();
        return true;
    }
    if (key === "k" || key === "ArrowUp") {
        moveLine(shifted ? -10 : -1);
        win.fire();
        return true;
    }
    if (key === "h" || key === "ArrowLeft") {
        st.col = Math.max(0, st.col - 1);
        win.fire();
        return true;
    }
    if (key === "l" || key === "ArrowRight") {
        const line = currentLine();
        st.col = line ? clampCol(line.text, st.col + 1) : 0;
        win.fire();
        return true;
    }
    if (key === "w") {
        const line = currentLine();
        if (line) {
            let at = st.col + 1;
            while (at < line.text.length && !isWordChar(line.text[at])) at++;
            st.col = clampCol(line.text, at);
        }
        win.fire();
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
        win.fire();
        return true;
    }
    if (key === "0") {
        st.col = 0;
        win.fire();
        return true;
    }
    if (key === "^") {
        const line = currentLine();
        if (line) {
            const m = /\S/.exec(line.text);
            st.col = m ? m.index : 0;
        }
        win.fire();
        return true;
    }
    if (key === "$") {
        const line = currentLine();
        st.col = line ? clampCol(line.text, line.text.length) : 0;
        win.fire();
        return true;
    }
    if (key === "v" || key === "V" || (key === "v" && shifted)) {
        st.visualAnchor = st.visualAnchor === null ? st.line : null;
        st.message = st.visualAnchor === null ? "" : "-- VISUAL --";
        win.fire();
        return true;
    }
    if (key === "C" || (key === "c" && shifted)) {
        flush(win, false);
        return true;
    }
    if (key === "c") {
        editOrCreateCommentAtCursor(win);
        return true;
    }
    if (key === "d") {
        deleteCommentAtCursor(win);
        return true;
    }
    return false;
}

export function handleKey(win: ReviewWindow, ev: ComposerKeyEvent): boolean {
    const key = ev.key;
    if (st.editing) {
        if (key === "Escape") {
            closeEditor(win);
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
        win.fire();
        return true;
    }
    if (ctrl && lower === "w" && st.pending !== "w") {
        st.pending = "w";
        win.fire();
        return true;
    }
    if (st.pending !== "" && handlePendingKey(win, key, shifted)) return true;
    if (ctrl && lower === "d") {
        if (st.focus === "files") moveFileCursor(10);
        else moveLine(10);
        win.fire();
        return true;
    }
    if (ctrl && lower === "u") {
        if (st.focus === "files") moveFileCursor(-10);
        else moveLine(-10);
        win.fire();
        return true;
    }
    if (ctrl && lower === "o") {
        if (st.focus === "diff") jumpHistory(-1);
        win.fire();
        return true;
    }
    if (alt && lower === "i") {
        if (st.focus === "diff") jumpHistory(1);
        win.fire();
        return true;
    }
    if (ctrl || alt || meta) return false;
    if (key === "?") {
        st.message = "Tab/S-Tab next/previous file · C-w h/l or Space b switch pane · files: j/k gg/G C-d/u, h/l collapse/expand, Enter open · diff: j/k gg/G v c add/edit d gd []c · r or Space r: c/d/C/r/l/h/o/i · q abort · Q submit";
        win.fire();
        return true;
    }
    if (key === "Escape") {
        if (st.pending === "" && st.visualAnchor === null && st.message === "" && st.focus === "diff") return false;
        st.pending = "";
        st.visualAnchor = null;
        st.message = "";
        st.focus = "diff";
        win.fire();
        return true;
    }
    if (key === "Q" || (key === "q" && shifted)) {
        flush(win, true);
        return true;
    }
    if (key === "q") {
        abort(win, true);
        return true;
    }
    if (key === "R" || (lower === "r" && shifted)) {
        refreshReview();
        win.fire();
        return true;
    }
    if (key === "r") {
        st.pending = "r";
        win.fire();
        return true;
    }
    if (key === " " || key === "Space") {
        st.pending = " ";
        win.fire();
        return true;
    }
    return st.focus === "files" ? handleFilesKey(win, key, shifted) : handleDiffKey(win, key, shifted);
}
