import plugin from "@opencode/plugin";
import ui from "@opencode/ui";
import native from "@cubby/native";

type Side = "old" | "new";
type LineKind = "context" | "add" | "del";
type Layout = "unified" | "split";
type Mode = "working" | "branch";

interface DiffLine {
    kind: LineKind;
    oldNo: number | null;
    newNo: number | null;
    text: string;
    hunk: number;
}

interface DiffHunk {
    header: string;
}

interface ReviewFile {
    worktree: string;
    worktreeName: string;
    path: string;
    status: string;
    additions: number;
    deletions: number;
    lines: DiffLine[];
    hunks: DiffHunk[];
    synthetic?: boolean;
}

interface ReviewWorktree {
    path: string;
    name: string;
    ok: boolean;
    error: string | null;
    branch: string | null;
    files: ReviewFile[];
}

interface ReviewComment {
    id: number;
    worktree: string;
    worktreeName: string;
    path: string;
    side: Side;
    lineStart: number;
    lineEnd: number;
    lines: { kind: LineKind; text: string }[];
    comment: string;
}

interface Selection {
    worktree: string;
    path: string;
    line: number;
    col: number;
    visual: number | null;
}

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
    mode: Mode;
    layout: Layout;
    highlight: boolean;
    refreshTick: number;
    worktrees: ReviewWorktree[];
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
    mode: "working",
    layout: "unified",
    highlight: true,
    refreshTick: 0,
    worktrees: [],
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

function parsePatch(worktree: string, worktreeName: string, patch: string): ReviewFile[] {
    const files: ReviewFile[] = [];
    if (!patch) return files;
    let file: ReviewFile | null = null;
    let oldPath = "";
    let newPath = "";
    let status = "modified";
    let oldNo = 0;
    let newNo = 0;
    let hunk = -1;
    const raw = patch.split("\n");
    for (let i = 0; i < raw.length; i++) {
        const line = raw[i].replace(/\r$/, "");
        if (line.startsWith("diff --git ")) {
            if (file) files.push(file);
            file = {
                worktree,
                worktreeName,
                path: "",
                status: "modified",
                additions: 0,
                deletions: 0,
                lines: [],
                hunks: [],
            };
            oldPath = "";
            newPath = "";
            status = "modified";
            hunk = -1;
            continue;
        }
        if (!file) continue;
        if (line.startsWith("new file mode")) {
            status = "added";
            continue;
        }
        if (line.startsWith("deleted file mode")) {
            status = "deleted";
            continue;
        }
        if (line.startsWith("rename from ") || line.startsWith("rename to ")) {
            status = "renamed";
            continue;
        }
        if (line.startsWith("--- ")) {
            const p = line.slice(4).split("\t")[0].trim();
            oldPath = p === "/dev/null" ? "" : p.replace(/^a\//, "");
            continue;
        }
        if (line.startsWith("+++ ")) {
            const p = line.slice(4).split("\t")[0].trim();
            newPath = p === "/dev/null" ? "" : p.replace(/^b\//, "");
            file.path = newPath || oldPath;
            if (!oldPath) status = "added";
            else if (!newPath) status = "deleted";
            file.status = status;
            continue;
        }
        if (line.startsWith("@@")) {
            const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/.exec(line);
            if (!match) continue;
            oldNo = parseInt(match[1], 10);
            newNo = parseInt(match[2], 10);
            hunk++;
            file.hunks.push({ header: line });
            continue;
        }
        if (hunk < 0) continue;
        if (line.startsWith("+")) {
            file.lines.push({ kind: "add", oldNo: null, newNo, text: line.slice(1), hunk });
            file.additions++;
            newNo++;
        } else if (line.startsWith("-")) {
            file.lines.push({ kind: "del", oldNo, newNo: null, text: line.slice(1), hunk });
            file.deletions++;
            oldNo++;
        } else if (line.startsWith(" ")) {
            file.lines.push({ kind: "context", oldNo, newNo, text: line.slice(1), hunk });
            oldNo++;
            newNo++;
        }
    }
    if (file) files.push(file);
    return files.filter((f) => f.path !== "" && (f.lines.length > 0 || f.hunks.length > 0));
}

function taskKey(task: CubbyTask | null, mode: Mode, tick: number): string {
    if (!task) return "";
    return `${task.dir}|${task.topic}|${task.worktrees.map((w) => w.path).join(",")}|${mode}|${tick}`;
}

function findWorktree(path: string): ReviewWorktree | null {
    return st.worktrees.find((w) => w.path === path) || null;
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

function lineNumber(line: DiffLine, side: Side): number | null {
    return side === "old" ? line.oldNo : line.newNo;
}

function lineSide(line: DiffLine): Side {
    return line.kind === "del" ? "old" : "new";
}

function isWordChar(c: string | undefined): boolean {
    return c !== undefined && /[A-Za-z0-9_$]/.test(c);
}

function wordAt(text: string, col: number): string {
    let at = Math.max(0, Math.min(col, Math.max(0, text.length - 1)));
    if (!isWordChar(text[at])) {
        while (at < text.length && !isWordChar(text[at])) at++;
        if (at >= text.length) {
            at = Math.max(0, Math.min(col, text.length));
            while (at > 0 && !isWordChar(text[at - 1])) at--;
        }
    }
    if (!isWordChar(text[at])) return "";
    let start = at;
    let end = at;
    while (start > 0 && isWordChar(text[start - 1])) start--;
    while (end < text.length && isWordChar(text[end])) end++;
    return text.slice(start, end);
}

function clampCol(text: string, col: number): number {
    if (text.length === 0) return 0;
    return Math.max(0, Math.min(col, text.length - 1));
}

function xmlAttr(value: string): string {
    return value.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function xmlText(value: string): string {
    return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function formatReview(task: CubbyTask | null): string {
    const lines: string[] = [];
    lines.push("<review" + (task ? ` task="${xmlAttr(task.topic)}" branch="${xmlAttr(task.branch)}" base="${xmlAttr(task.base)}"` : "") + ">");
    const groups = new Map<string, ReviewComment[]>();
    for (const c of st.comments) {
        const key = `${c.worktree}\u0000${c.worktreeName}\u0000${c.path}`;
        const list = groups.get(key) || [];
        list.push(c);
        groups.set(key, list);
    }
    let id = 0;
    for (const [key, group] of groups) {
        const parts = key.split("\u0000");
        const worktree = parts[0];
        const worktreeName = parts[1];
        const path = parts[2];
        lines.push(`  <file path="${xmlAttr(path)}" worktree="${xmlAttr(worktreeName)}" root="${xmlAttr(worktree)}">`);
        group.sort((a, b) => (a.side !== b.side ? (a.side === "old" ? -1 : 1) : a.lineStart - b.lineStart));
        for (const c of group) {
            id++;
            const range = c.lineStart === c.lineEnd ? `${c.lineStart}` : `${c.lineStart}-${c.lineEnd}`;
            lines.push(`    <comment id="${id}" lines="${range}" side="${c.side}">`);
            if (c.lines.length > 0) {
                lines.push("      <code>");
                for (const l of c.lines) {
                    lines.push(`        ${xmlText(l.text)}`);
                }
                lines.push("      </code>");
            }
            lines.push("      <feedback>");
            for (const l of c.comment.split("\n")) {
                lines.push(`        ${xmlText(l)}`);
            }
            lines.push("      </feedback>");
            lines.push("    </comment>");
        }
        lines.push("  </file>");
    }
    lines.push("</review>");
    const preamble =
        "This is a structured LOCAL review/question block. In your response:\n" +
        "  - Refer to each comment by its numeric id (e.g. \"Comment 1\")\n" +
        "  - Please address address each of the specified items and describe the changes made for each item with no more than two bullets.\n" +
        "  - If multiple comments are roughly equivalent, consolidate the feedback into one response.\n";
    const body = lines.join("\n");
    const longest = Math.max(0, ...(body.match(/`+/g) || []).map((run) => run.length));
    const fence = "`".repeat(Math.max(3, longest + 1));
    return `${preamble}\n${fence}\n${body}\n${fence}\n`;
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
        for (const wt of st.worktrees) {
            if (wt.files.length > 0) {
                st.selected = { worktree: wt.path, path: wt.files[0].path };
                st.line = 0;
                st.col = 0;
                st.visualAnchor = null;
                return;
            }
        }
        st.selected = null;
    }

    async function load(task: CubbyTask | null, force: boolean): Promise<void> {
        if (!task || task.worktrees.length === 0) {
            st.worktrees = [];
            st.loadedKey = "";
            st.editing = null;
            st.selected = null;
            return;
        }
        const key = taskKey(task, st.mode, force ? st.refreshTick : 0);
        const plainKey = taskKey(task, st.mode, 0);
        if (st.loadedKey === plainKey && !force) return;
        if (st.loadingKey === key) return;
        st.loadingKey = key;
        st.loading = true;
        st.error = "";
        try {
            const res = await native.review(task.worktrees.map((w) => w.path), st.mode);
            if (st.loadingKey !== key) return;
            const byPath = new Map(task.worktrees.map((w) => [w.path, w.name]));
            st.worktrees = res.worktrees.map((wt) => ({
                path: wt.path,
                name: byPath.get(wt.path) || wt.path.split("/").pop() || wt.path,
                ok: wt.ok,
                error: wt.error,
                branch: wt.branch,
                files: parsePatch(wt.path, byPath.get(wt.path) || wt.path, wt.patch),
            }));
            st.loadedKey = plainKey;
            st.loading = false;
            st.loadingKey = "";
            ensureSelection();
            st.message = "";
        } catch (e) {
            if (st.loadingKey !== key) return;
            st.loading = false;
            st.loadingKey = "";
            st.loadedKey = plainKey;
            st.error = String(e);
        }
        fire();
    }

    function selectLine(index: number, col: number | null = null): void {
        const file = currentFile();
        if (!file || file.lines.length === 0) return;
        st.line = Math.max(0, Math.min(index, file.lines.length - 1));
        const line = file.lines[st.line];
        if (col !== null) st.col = clampCol(line.text, col);
        else st.col = clampCol(line.text, Math.min(st.col, line.text.length));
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
        st.selected = { worktree: j.worktree, path: j.path };
        let index = file.lines.findIndex((l) => (l.newNo ?? l.oldNo) === j.line);
        if (index < 0) index = Math.max(0, Math.min(j.line - 1, file.lines.length - 1));
        st.line = index;
        st.col = j.col;
        st.visualAnchor = null;
        native.act("blurComposer", {});
    }

    function commentsFor(file: ReviewFile): ReviewComment[] {
        return st.comments.filter((c) => c.worktree === file.worktree && c.path === file.path);
    }

    function commentOnLine(file: ReviewFile, line: DiffLine): ReviewComment | null {
        const side = lineSide(line);
        const num = lineNumber(line, side);
        if (num === null) return null;
        for (let i = st.comments.length - 1; i >= 0; i--) {
            const c = st.comments[i];
            if (c.worktree === file.worktree && c.path === file.path && c.side === side && num >= c.lineStart && num <= c.lineEnd) return c;
        }
        return null;
    }

    function openEditorForSelection(): void {
        const file = currentFile();
        if (!file) return;
        const line = currentLine();
        if (!line) return;
        const a = st.visualAnchor === null ? st.line : Math.min(st.visualAnchor, st.line);
        const b = st.visualAnchor === null ? st.line : Math.max(st.visualAnchor, st.line);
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
        native.act("pluginField", { text: "", focus: true });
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
        native.act("pluginField", { text: comment.comment, focus: true });
        fire();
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
        st.editing = null;
        st.pending = "";
        native.act("pluginFieldBlur", {});
        fire();
    }

    function cancelEditor(): void {
        st.editing = null;
        st.pending = "";
        native.act("pluginFieldBlur", {});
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
        const text = formatReview(native.state().task);
        const count = st.comments.length;
        System.CopyText(text);
        st.comments = [];
        st.editing = null;
        st.visualAnchor = null;
        native.act("pluginFieldBlur", {});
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
        st.selected = { worktree: match.worktree, path: match.path };
        st.line = index;
        st.col = 0;
        st.visualAnchor = null;
        st.message = `Jumped to definition of ${word} at ${match.path}:${match.line}`;
        native.act("blurComposer", {});
        fire();
    }

    function handleKey(ev: ComposerKeyEvent): boolean {
        if (st.editing) return false;
        const key = ev.key;
        const ctrl = ev.ctrl;
        const alt = ev.alt;
        const meta = ev.meta;
        const shifted = ev.shift;
        if (ctrl && key.toLowerCase() === "d") {
            moveLine(10);
            fire();
            return true;
        }
        if (ctrl && key.toLowerCase() === "u") {
            moveLine(-10);
            fire();
            return true;
        }
        if (ctrl && key.toLowerCase() === "o") {
            jumpHistory(-1);
            fire();
            return true;
        }
        if (alt && key.toLowerCase() === "i") {
            jumpHistory(1);
            fire();
            return true;
        }
        if (ctrl || alt || meta) return false;
        if (st.pending === "r") {
            st.pending = "";
            const k = key.toLowerCase();
            if (k === "c" && shifted) {
                flush(false);
                return true;
            }
            if (k === "c") {
                openEditorForSelection();
                return true;
            }
            if (k === "d" && !shifted) {
                deleteCommentAtCursor();
                return true;
            }
            if (k === "r") {
                native.act("refreshTask", {});
                st.refreshTick++;
                st.loadedKey = "";
                st.message = "Refreshing...";
                fire();
                return true;
            }
            if (k === "l") {
                st.layout = st.layout === "unified" ? "split" : "unified";
                fire();
                return true;
            }
            if (k === "h") {
                st.highlight = !st.highlight;
                fire();
                return true;
            }
            if (k === "o") {
                jumpHistory(-1);
                fire();
                return true;
            }
            if (k === "i") {
                jumpHistory(1);
                fire();
                return true;
            }
            fire();
            return true;
        }
        if (st.pending === "g") {
            st.pending = "";
            if (key.toLowerCase() === "g") {
                st.line = 0;
                st.col = 0;
                fire();
                return true;
            }
            if (key.toLowerCase() === "d") {
                void jumpDefinition();
                return true;
            }
            fire();
            return true;
        }
        if (st.pending === "[" || st.pending === "]") {
            const dir = st.pending === "]" ? 1 : -1;
            st.pending = "";
            if (key.toLowerCase() === "c") {
                nextHunk(dir);
                fire();
                return true;
            }
            fire();
            return true;
        }
        if (key === "r") {
            if (shifted) {
                native.act("refreshTask", {});
                st.refreshTick++;
                st.loadedKey = "";
                fire();
                return true;
            }
            st.pending = "r";
            fire();
            return true;
        }
        if (key === "g") {
            st.pending = "g";
            fire();
            return true;
        }
        if (key === "G" || (key === "g" && shifted)) {
            const file = currentFile();
            if (file) {
                st.line = Math.max(0, file.lines.length - 1);
                st.col = 0;
            }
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
        if (key === "Escape") {
            st.visualAnchor = null;
            st.message = "";
            fire();
            return true;
        }
        if (key === "c") {
            openEditorForSelection();
            return true;
        }
        if (key === "d") {
            deleteCommentAtCursor();
            return true;
        }
        if (key === "C" || (key === "c" && shifted)) {
            flush(false);
            return true;
        }
        if (key === "q") {
            abort(true);
            return true;
        }
        if (key === "Q" || (key === "q" && shifted)) {
            flush(true);
            return true;
        }
        if (key === "?") {
            st.message = "j/k move · gg/G · v range · c comment · d delete · gd definition · r c/d/C/r/l/h · q abort · Q submit";
            fire();
            return true;
        }
        return false;
    }

    extra.OnPanelKey(handleKey);

    function renderCommentCard(view: View, comment: ReviewComment, key: string): UiNode {
        const isEditing = st.editing !== null && st.editing.commentId === comment.id;
        return ui.col(
            {
                key,
                w: "full",
                ml: 82,
                mr: 8,
                my: 2,
                px: 10,
                py: 6,
                gap: 4,
                radius: 6,
                fill: "surface-1",
                border: "border-base",
                borderWidth: 1,
            },
            [
                ui.row(
                    { w: "full", gap: 6, align: "center" },
                    [
                        ui.text(`Comment ${comment.id} · ${comment.path}:${comment.lineStart}${comment.lineEnd !== comment.lineStart ? `-${comment.lineEnd}` : ""}`, {
                            grow: 1,
                            size: 11,
                            color: "text-weak",
                            truncate: true,
                        }),
                        ui.box(
                            { role: "button", px: 5, py: 1, radius: 4, hover: "surface-hover", onPress: view.Handler(() => editComment(comment)) },
                            [ui.text("Edit", { size: 11, color: "text-weak" })],
                        ),
                        ui.box(
                            {
                                role: "button",
                                px: 5,
                                py: 1,
                                radius: 4,
                                hover: "surface-hover",
                                onPress: view.Handler(() => {
                                    st.comments = st.comments.filter((c) => c.id !== comment.id);
                                    if (st.editing && st.editing.commentId === comment.id) {
                                        st.editing = null;
                                        native.act("pluginFieldBlur", {});
                                    }
                                    fire();
                                }),
                            },
                            [ui.text("Delete", { size: 11, color: "text-weak" })],
                        ),
                    ],
                ),
                isEditing
                    ? ui.field({
                          editor,
                          key: `editor-inline-${comment.id}`,
                          w: "full",
                          multiline: true,
                          mono: true,
                          placeholder: "Write feedback…",
                          keys: ["Escape", "Mod+Enter"],
                          onKey: view.Handler((ev: UiEvent) => {
                              if (ev.keyName === "Escape") cancelEditor();
                              else if (ev.keyName === "Mod+Enter") commitEditor(ev.text || "");
                          }),
                      })
                    : ui.markdown({ source: comment.comment, w: "full", size: "normal", color: "text-chrome" }),
            ],
        );
    }

    function renderNewEditor(view: View, editing: Editing, key: string): UiNode {
        return ui.col(
            {
                key,
                w: "full",
                ml: 82,
                mr: 8,
                my: 2,
                px: 10,
                py: 6,
                gap: 4,
                radius: 6,
                fill: "surface-1",
                border: "accent",
                borderWidth: 1,
            },
            [
                ui.text(`New comment · ${editing.path}:${editing.lineStart}${editing.lineEnd !== editing.lineStart ? `-${editing.lineEnd}` : ""}`, {
                    size: 11,
                    color: "text-weak",
                }),
                ui.field({
                    editor,
                    key: `${key}-field`,
                    w: "full",
                    multiline: true,
                    mono: true,
                    placeholder: "Write feedback… (Mod+Enter to save, Esc to cancel)",
                    keys: ["Escape", "Mod+Enter"],
                    onKey: view.Handler((ev: UiEvent) => {
                        if (ev.keyName === "Escape") cancelEditor();
                        else if (ev.keyName === "Mod+Enter") commitEditor(ev.text || "");
                    }),
                }),
            ],
        );
    }

    function renderDiff(view: View, file: ReviewFile): UiNode {
        const children: UiNode[] = [];
        let lastHunk = -2;
        const visual = st.visualAnchor === null ? null : [Math.min(st.visualAnchor, st.line), Math.max(st.visualAnchor, st.line)];
        for (let i = 0; i < file.lines.length; i++) {
            const line = file.lines[i];
            if (line.hunk !== lastHunk) {
                lastHunk = line.hunk;
                const header = file.hunks[line.hunk] ? file.hunks[line.hunk].header : "";
                children.push(
                    ui.row(
                        {
                            key: `hunk-${i}`,
                            w: "full",
                            h: 22,
                            px: 6,
                            align: "center",
                            fill: "surface-1",
                        },
                        [ui.text(header, { size: 11, color: "text-weak", mono: true, truncate: true })],
                    ),
                );
            }
            const side = lineSide(line);
            const num = lineNumber(line, side);
            const comment = commentOnLine(file, line);
            const selected = i === st.line;
            const inVisual = visual !== null && i >= visual[0] && i <= visual[1];
            const editingHere =
                st.editing !== null &&
                st.editing.commentId === null &&
                st.editing.worktree === file.worktree &&
                st.editing.path === file.path &&
                st.editing.side === side &&
                num !== null &&
                num >= st.editing.lineStart &&
                num <= st.editing.lineEnd &&
                (st.editing.commentId !== null || i === st.line);
            let fill: Color | undefined;
            if (selected || inVisual) fill = "surface-selected";
            else if (st.highlight && line.kind === "add") fill = "status-success-bg";
            else if (st.highlight && line.kind === "del") fill = "status-danger-bg";
            const marker = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
            const markerColor: Color = line.kind === "add" ? "status-success" : line.kind === "del" ? "status-danger" : "text-weaker";
            const lineChildren: UiNode[] = [
                ui.text(line.oldNo !== null ? String(line.oldNo) : "", {
                    key: `old-${i}`,
                    w: 34,
                    size: 11,
                    color: "text-weaker",
                    mono: true,
                    noWrap: true,
                    textAlign: "end",
                }),
                ui.text(line.newNo !== null ? String(line.newNo) : "", {
                    key: `new-${i}`,
                    w: 34,
                    size: 11,
                    color: "text-weaker",
                    mono: true,
                    noWrap: true,
                    textAlign: "end",
                }),
                ui.text(marker, { key: `mark-${i}`, w: 14, size: 12, color: markerColor, mono: true }),
                ui.box(
                    {
                        key: `comment-pin-${i}`,
                        w: 18,
                        h: 18,
                        center: true,
                        radius: 4,
                        role: "button",
                        label: "Add comment",
                        onPress: view.Handler(() => {
                            st.line = i;
                            const l = file.lines[i];
                            st.col = clampCol(l.text, st.col);
                            st.visualAnchor = null;
                            openEditorForSelection();
                        }),
                    },
                    [ui.text(comment ? "●" : "+", { size: 12, color: comment ? "text-interactive" : "text-weaker" })],
                ),
                ui.text(line.text, {
                    key: `code-${i}`,
                    grow: 1,
                    shrink: true,
                    minW: 0,
                    size: 12.5,
                    color: "text-chrome",
                    mono: true,
                    noWrap: true,
                }),
            ];
            children.push(
                ui.row(
                    {
                        key: `line-${i}`,
                        w: "full",
                        h: 20,
                        gap: 4,
                        align: "center",
                        fill,
                        hover: "surface-hover",
                        hoverTransition: "instant",
                        onPress: view.Handler(() => {
                            selectLine(i, 0);
                            if (st.visualAnchor !== null) {
                                st.visualAnchor = st.visualAnchor;
                            }
                            fire();
                        }),
                    },
                    lineChildren,
                ),
            );
            if (comment) {
                children.push(renderCommentCard(view, comment, `comment-${comment.id}-${i}`));
            } else if (editingHere && st.editing) {
                children.push(renderNewEditor(view, st.editing, `editor-inline-new-${i}`));
            }
        }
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

    interface SplitRow {
        left: DiffLine | null;
        right: DiffLine | null;
        leftIndex: number | null;
        rightIndex: number | null;
    }

    function buildSplitRows(file: ReviewFile): SplitRow[] {
        const rows: SplitRow[] = [];
        let i = 0;
        while (i < file.lines.length) {
            const line = file.lines[i];
            if (line.kind === "context") {
                rows.push({ left: line, right: line, leftIndex: i, rightIndex: i });
                i++;
                continue;
            }
            const dels: { line: DiffLine; index: number }[] = [];
            const adds: { line: DiffLine; index: number }[] = [];
            while (i < file.lines.length && file.lines[i].kind === "del") {
                dels.push({ line: file.lines[i], index: i });
                i++;
            }
            while (i < file.lines.length && file.lines[i].kind === "add") {
                adds.push({ line: file.lines[i], index: i });
                i++;
            }
            if (dels.length === 0 && adds.length === 0) {
                i++;
                continue;
            }
            const count = Math.max(dels.length, adds.length);
            for (let k = 0; k < count; k++) {
                const d = dels[k];
                const a = adds[k];
                rows.push({
                    left: d ? d.line : null,
                    right: a ? a.line : null,
                    leftIndex: d ? d.index : null,
                    rightIndex: a ? a.index : null,
                });
            }
        }
        return rows;
    }

    function renderSplitDiff(view: View, file: ReviewFile): UiNode {
        const rows = buildSplitRows(file);
        const children: UiNode[] = [];
        const visual = st.visualAnchor === null ? null : [Math.min(st.visualAnchor, st.line), Math.max(st.visualAnchor, st.line)];
        let lastHunk = -2;
        const cell = (
            side: Side,
            line: DiffLine | null,
            index: number | null,
            rowKey: string,
        ): UiNode => {
            if (!line || index === null) return ui.row({ key: `${rowKey}-${side}-empty`, grow: 1, minW: 0, h: 20 }, []);
            const num = lineNumber(line, side);
            const comment = commentsOnLine(file, line).length > 0;
            const selected = index === st.line;
            const inVisual = visual !== null && index >= visual[0] && index <= visual[1];
            const editingHere = isEditingNewAt(file, line, index);
            const marker = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
            const markerColor: Color = line.kind === "add" ? "status-success" : line.kind === "del" ? "status-danger" : "text-weaker";
            let fill: Color | undefined;
            if (selected || inVisual) fill = "surface-selected";
            else if (st.highlight && line.kind === "add") fill = "status-success-bg";
            else if (st.highlight && line.kind === "del") fill = "status-danger-bg";
            return ui.row(
                {
                    key: `${rowKey}-${side}`,
                    grow: 1,
                    minW: 0,
                    h: 20,
                    gap: 3,
                    align: "center",
                    fill,
                    hover: "surface-hover",
                    hoverTransition: "instant",
                    onPress: view.Handler(() => {
                        selectLine(index, 0);
                        fire();
                    }),
                },
                [
                    ui.text(num !== null ? String(num) : "", {
                        w: 30,
                        size: 11,
                        color: "text-weaker",
                        mono: true,
                        noWrap: true,
                        textAlign: "end",
                    }),
                    ui.box(
                        {
                            w: 16,
                            h: 18,
                            center: true,
                            radius: 4,
                            role: "button",
                            label: "Add comment",
                            onPress: view.Handler(() => {
                                st.line = index;
                                const l = file.lines[index];
                                st.col = clampCol(l.text, st.col);
                                st.visualAnchor = null;
                                openEditorForSelection();
                            }),
                        },
                        [ui.text(comment ? "●" : "+", { size: 11, color: comment ? "text-interactive" : "text-weaker" })],
                    ),
                    ui.text(marker, { w: 10, size: 11, color: markerColor, mono: true }),
                    ui.text(line.text, {
                        grow: 1,
                        shrink: true,
                        minW: 0,
                        size: 12,
                        color: "text-chrome",
                        mono: true,
                        noWrap: true,
                    }),
                ],
            );
        };
        for (let r = 0; r < rows.length; r++) {
            const row = rows[r];
            const anchor = row.left || row.right;
            if (!anchor) continue;
            if (anchor.hunk !== lastHunk) {
                lastHunk = anchor.hunk;
                const header = file.hunks[anchor.hunk] ? file.hunks[anchor.hunk].header : "";
                children.push(
                    ui.row({ key: `split-hunk-${r}`, w: "full", h: 22, px: 6, align: "center", fill: "surface-1" }, [
                        ui.text(header, { size: 11, color: "text-weak", mono: true, truncate: true }),
                    ]),
                );
            }
            const selected =
                (row.leftIndex !== null && row.leftIndex === st.line) || (row.rightIndex !== null && row.rightIndex === st.line);
            const inVisual =
                visual !== null &&
                ((row.leftIndex !== null && row.leftIndex >= visual[0] && row.leftIndex <= visual[1]) ||
                    (row.rightIndex !== null && row.rightIndex >= visual[0] && row.rightIndex <= visual[1]));
            children.push(
                ui.row(
                    {
                        key: `split-row-${r}`,
                        w: "full",
                        h: 20,
                        gap: 0,
                        align: "center",
                        fill: selected || inVisual ? "surface-selected" : undefined,
                    },
                    [cell("old", row.left, row.leftIndex, `split-${r}`), cell("new", row.right, row.rightIndex, `split-${r}`)],
                ),
            );
            const seen = new Set<number>();
            for (const [line, index] of [
                [row.left, row.leftIndex] as [DiffLine | null, number | null],
                [row.right, row.rightIndex] as [DiffLine | null, number | null],
            ]) {
                if (!line || index === null) continue;
                for (const comment of commentsOnLine(file, line)) {
                    if (seen.has(comment.id)) continue;
                    seen.add(comment.id);
                    children.push(renderCommentCard(view, comment, `split-comment-${comment.id}-${r}`));
                }
                if (isEditingNewAt(file, line, index) && st.editing) {
                    children.push(renderNewEditor(view, st.editing, `split-editor-new-${r}-${index}`));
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
        const subtitle = task ? `${task.branch} · ${task.worktrees.length} worktree(s) · ${fileCount} file(s) · +${additions} -${deletions}` : "No tmt task for this session";
        const button = (key: string, text: string, fn: () => void): UiNode =>
            ui.button({
                key,
                text,
                size: "small",
                variant: "ghost",
                onPress: view.Handler(() => {
                    native.act("blurComposer", {});
                    fn();
                }),
            });
        return ui.col(
            {
                key: "task-review-header",
                w: "full",
                px: 10,
                py: 8,
                gap: 6,
                border: "border-base",
                fill: "bg-base",
            },
            [
                ui.row(
                    { w: "full", gap: 8, align: "center" },
                    [
                        ui.col({ grow: 1, shrink: true, minW: 0 }, [
                            ui.text(title, { size: 13, weight: "semibold", color: "text-strong", truncate: true }),
                            ui.text(subtitle, { size: 11, color: "text-weak", truncate: true }),
                        ]),
                    ],
                ),
                ui.row(
                    { w: "full", gap: 4, align: "center", wrap: true },
                    [
                        button("mode-toggle", st.mode === "working" ? "Working" : "Branch", () => {
                            st.mode = st.mode === "working" ? "branch" : "working";
                            st.loadedKey = "";
                            st.message = "";
                            fire();
                        }),
                        button("layout-toggle", st.layout === "unified" ? "Unified" : "Split", () => {
                            st.layout = st.layout === "unified" ? "split" : "unified";
                            fire();
                        }),
                        button("highlight-toggle", st.highlight ? "Highlight" : "Plain", () => {
                            st.highlight = !st.highlight;
                            fire();
                        }),
                        button("refresh", "Refresh", () => {
                            native.act("refreshTask", {});
                            st.refreshTick++;
                            st.loadedKey = "";
                            st.message = "Refreshing...";
                            fire();
                        }),
                        button("flush", `Flush (${st.comments.length})`, () => flush(false)),
                        button("submit", "Submit", () => flush(true)),
                        button("abort", "Abort", () => abort(true)),
                    ],
                ),
                st.message
                    ? ui.text(st.message, { key: "task-review-message", size: 11, color: "text-weak", wrap: true })
                    : ui.text("j/k move · gg/G · v range · c comment · d delete · gd definition · r c/d/C/r/l/h · q abort · Q submit", {
                          key: "task-review-hint",
                          size: 11,
                          color: "text-weaker",
                          wrap: true,
                      }),
            ],
        );
    }

    function renderSidebar(view: View): UiNode {
        const rows: UiNode[] = [];
        for (const wt of st.worktrees) {
            rows.push(
                ui.row({ key: `wt-${wt.path}`, w: "full", px: 6, py: 4, gap: 4, align: "center", fill: "surface-1" }, [
                    ui.text(wt.name, { size: 11.5, weight: "semibold", color: "text-strong", truncate: true, grow: 1 }),
                    ui.text(wt.branch || "", { size: 10, color: "text-weak", truncate: true }),
                ]),
            );
            if (!wt.ok) {
                rows.push(ui.text(wt.error || "Failed to read changes", { size: 11, color: "status-danger", px: 10, py: 4, wrap: true }));
                continue;
            }
            if (wt.files.length === 0) {
                rows.push(ui.text("No changes", { size: 11, color: "text-weaker", px: 10, py: 4 }));
                continue;
            }
            for (const file of wt.files) {
                const active = st.selected !== null && st.selected.worktree === wt.path && st.selected.path === file.path;
                const count = st.comments.filter((c) => c.worktree === wt.path && c.path === file.path).length;
                const statusLetter = file.status === "added" ? "A" : file.status === "deleted" ? "D" : file.status === "renamed" ? "R" : "M";
                rows.push(
                    ui.row(
                        {
                            key: `file-${wt.path}-${file.path}`,
                            w: "full",
                            px: 8,
                            py: 3,
                            gap: 5,
                            align: "center",
                            fill: active ? "surface-selected" : undefined,
                            hover: "surface-hover",
                            hoverTransition: "instant",
                            onPress: view.Handler(() => {
                                st.selected = { worktree: wt.path, path: file.path };
                                st.line = 0;
                                st.col = 0;
                                st.visualAnchor = null;
                                native.act("blurComposer", {});
                                fire();
                            }),
                        },
                        [
                            ui.text(statusLetter, {
                                size: 11,
                                weight: "semibold",
                                color: file.status === "added" ? "status-success" : file.status === "deleted" ? "status-danger" : "text-weak",
                            }),
                            ui.text(file.path, { size: 11.5, color: active ? "text-strong" : "text-chrome", grow: 1, shrink: true, minW: 0, truncate: true }),
                            count > 0 ? ui.text(`●${count}`, { size: 10, color: "text-interactive" }) : null,
                            ui.text(`+${file.additions}`, { size: 10, color: "status-success" }),
                            ui.text(`-${file.deletions}`, { size: 10, color: "status-danger" }),
                        ],
                    ),
                );
            }
        }
        return ui.col(
            {
                key: "task-review-sidebar",
                w: 220,
                h: "full",
                minH: 0,
                scrollY: true,
                border: "border-base",
                fill: "bg-weak",
            },
            rows,
        );
    }

    function renderEmpty(task: CubbyTask | null): UiNode {
        let text = "Open a session inside a tmt task to review its worktrees.";
        if (!task) text = "This session is not inside a tmt task. Open a tmt task session to review all its worktrees.";
        else if (st.loading) text = "Loading task changes…";
        else if (st.error) text = st.error;
        else if (task.worktrees.length === 0) text = "This task has no git worktrees.";
        else text = "No uncommitted changes across this task's worktrees.";
        return ui.col({ key: "task-review-empty", w: "full", grow: 1, center: true }, [ui.text(text, { size: 12, color: "text-weak", wrap: true, textAlign: "center" })]);
    }

    ctx.AddPanel({
        id: "task",
        title: "Task Review",
        icon: "review",
        render(view: View): UiNode {
            changed.Version();
            const state = native.state();
            const task = state.task || null;
            void load(task, false);
            const file = currentFile();
            const body =
                !task || task.worktrees.length === 0 || st.worktrees.length === 0
                    ? renderEmpty(task)
                    : file
                      ? ui.col({ key: "task-review-diff-scroll", w: "full", grow: 1, minH: 0, scrollY: true, scrollX: true, px: 0, py: 0 }, [
                            st.layout === "split" ? renderSplitDiff(view, file) : renderDiff(view, file),
                        ])
                      : renderEmpty(task);
            return ui.col(
                {
                    key: "task-review-root",
                    w: "full",
                    h: "full",
                    gap: 0,
                    onPress: view.Handler(() => {
                        native.act("blurComposer", {});
                    }),
                },
                [
                    renderHeader(view, task),
                    ui.row({ key: "task-review-body", w: "full", grow: 1, minH: 0 }, [renderSidebar(view), ui.col({ grow: 1, minH: 0, minW: 0 }, [body])]),
                ],
            );
        },
    });
});
