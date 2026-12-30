import native from "@cubby/native";
import { lineNumber } from "./patch";
import type { LineKind, ReviewFile } from "./patch";
import { expandAncestors, revealCursor, syncFileCursor } from "./selection";
import { currentFile, currentLine, findWorktree, st } from "./state";
import type { ReviewWindow } from "./state";
import { wordAt } from "./words";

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

export function jumpHistory(dir: number): void {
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

export async function jumpDefinition(win: ReviewWindow): Promise<void> {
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
        win.fire();
        return;
    }
    const task = native.state().task;
    const dirs = task && task.worktrees.length > 0 ? task.worktrees.map((w) => w.path) : [file.worktree];
    st.message = `Finding definition of ${word}...`;
    win.fire();
    const res = await native.definitions(dirs, word);
    if (res.matches.length === 0) {
        st.message = `No definition found for ${word}`;
        win.fire();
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
            win.fire();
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
    win.fire();
}
