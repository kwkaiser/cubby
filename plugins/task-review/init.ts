import plugin from "@opencode/plugin";
import ui from "@opencode/ui";
import native from "@cubby/native";
import * as vim from "./vim";

const T_TITLE = { size: 14, weight: "medium", color: "text-strong" } as const;
const T_MED = { size: 13, weight: "medium", color: "text-strong" } as const;
const T_BODY = { size: 13, color: "text-chrome" } as const;
const T_BODY_MUTED = { size: 13, color: "text-weak" } as const;
const T_SMALL = { size: 12, color: "text-weak" } as const;
const T_FAINT = { size: 12, color: "text-weaker" } as const;
const T_MONO = { size: 13, mono: true, color: "text-chrome", lineHeight: 24 } as const;
const T_MONO_SMALL = { size: 12, mono: true, color: "text-weak", lineHeight: 18 } as const;
const LINE_H = 24;
const FILE_ROW_H = 28;
const HUNK_H = 24;
const FILE_HEADER_H = 36;
const TREE_INDENT = 12;

type Side = "old" | "new";
type LineKind = "context" | "add" | "del";
type Layout = "unified" | "split";
type Mode = "working" | "branch";
type Focus = "files" | "diff";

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

interface TreeRow {
    kind: "dir" | "file";
    worktree: string;
    path: string;
    name: string;
    depth: number;
}

interface DirNode {
    name: string;
    path: string;
    dirs: Map<string, DirNode>;
    files: ReviewFile[];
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
    signature: string;
    mode: Mode;
    layout: Layout;
    highlight: boolean;
    focus: Focus;
    fileCursor: number;
    worktrees: ReviewWorktree[];
    collapsed: Set<string>;
    dirCollapsed: Set<string>;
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
    dirCollapsed: new Set<string>(),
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

const vimBuf: vim.Buffer = {
    mode: "insert",
    cursor: 0,
    count: "",
    op: null,
    obj: null,
    pending: null,
    gPrefix: false,
    reg: { text: "", linewise: false },
    undo: [],
    redo: [],
    insertBase: null,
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

function taskKey(task: CubbyTask | null, mode: Mode): string {
    if (!task) return "";
    return `${task.dir}|${task.topic}|${task.worktrees.map((w) => w.path).join(",")}|${mode}`;
}

function findWorktree(path: string): ReviewWorktree | null {
    return st.worktrees.find((w) => w.path === path) || null;
}

function toggleCollapsed(path: string): void {
    if (st.collapsed.has(path)) st.collapsed.delete(path);
    else st.collapsed.add(path);
    clampFileCursor();
}

function dirKey(worktree: string, dir: string): string {
    return `${worktree}\u0000${dir}`;
}

function isDirCollapsed(worktree: string, dir: string): boolean {
    return st.dirCollapsed.has(dirKey(worktree, dir));
}

function expandAncestors(worktree: string, path: string): void {
    const parts = path.split("/");
    let dir = "";
    for (let i = 0; i < parts.length - 1; i++) {
        dir = dir ? `${dir}/${parts[i]}` : parts[i];
        st.dirCollapsed.delete(dirKey(worktree, dir));
    }
}

function toggleDir(worktree: string, dir: string): void {
    const key = dirKey(worktree, dir);
    const before = treeRows();
    const prev = before.length > 0 ? before[Math.max(0, Math.min(st.fileCursor, before.length - 1))] : null;
    const collapse = !st.dirCollapsed.has(key);
    if (collapse) st.dirCollapsed.add(key);
    else st.dirCollapsed.delete(key);
    if (collapse && prev && prev.worktree === worktree && prev.path.startsWith(dir + "/")) {
        const rows = treeRows();
        const index = rows.findIndex((row) => row.kind === "dir" && row.worktree === worktree && row.path === dir);
        if (index >= 0) st.fileCursor = index;
    }
    clampFileCursor();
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

function baseName(path: string): string {
    const idx = path.lastIndexOf("/");
    return idx >= 0 ? path.slice(idx + 1) : path;
}

function compareNames(a: string, b: string): number {
    return a < b ? -1 : a > b ? 1 : 0;
}

function buildDirTree(files: ReviewFile[]): DirNode {
    const root: DirNode = { name: "", path: "", dirs: new Map(), files: [] };
    for (const file of files) {
        const parts = file.path.split("/").filter((part) => part.length > 0);
        if (parts.length === 0) continue;
        let node = root;
        for (let i = 0; i < parts.length - 1; i++) {
            const name = parts[i];
            let child = node.dirs.get(name);
            if (!child) {
                child = { name, path: parts.slice(0, i + 1).join("/"), dirs: new Map(), files: [] };
                node.dirs.set(name, child);
            }
            node = child;
        }
        node.files.push(file);
    }
    return root;
}

function sortedDirs(node: DirNode): DirNode[] {
    return [...node.dirs.values()].sort((a, b) => compareNames(a.name, b.name));
}

function sortedFiles(node: DirNode): ReviewFile[] {
    return [...node.files].sort((a, b) => compareNames(baseName(a.path), baseName(b.path)));
}

function appendTreeRows(rows: TreeRow[], worktree: string, node: DirNode, depth: number): void {
    for (const dir of sortedDirs(node)) {
        rows.push({ kind: "dir", worktree, path: dir.path, name: dir.name, depth });
        if (!isDirCollapsed(worktree, dir.path)) appendTreeRows(rows, worktree, dir, depth + 1);
    }
    for (const file of sortedFiles(node)) {
        rows.push({ kind: "file", worktree, path: file.path, name: baseName(file.path), depth });
    }
}

function treeRows(): TreeRow[] {
    const rows: TreeRow[] = [];
    for (const wt of st.worktrees) {
        if (!wt.ok || st.collapsed.has(wt.path)) continue;
        appendTreeRows(rows, wt.path, buildDirTree(wt.files), 0);
    }
    return rows;
}

function clampFileCursor(): void {
    const rows = treeRows();
    if (rows.length === 0) st.fileCursor = 0;
    else st.fileCursor = Math.max(0, Math.min(st.fileCursor, rows.length - 1));
}

function syncFileCursor(): void {
    if (st.selected) {
        const wt = findWorktree(st.selected.worktree);
        if (wt && wt.ok && !st.collapsed.has(wt.path)) expandAncestors(st.selected.worktree, st.selected.path);
    }
    const rows = treeRows();
    if (rows.length === 0) {
        st.fileCursor = 0;
        return;
    }
    if (st.selected) {
        const idx = rows.findIndex((row) => row.kind === "file" && row.worktree === st.selected!.worktree && row.path === st.selected!.path);
        if (idx >= 0) {
            st.fileCursor = idx;
            return;
        }
    }
    clampFileCursor();
}

function restoreFileCursor(prev: TreeRow | null): void {
    const rows = treeRows();
    if (rows.length === 0) {
        st.fileCursor = 0;
        return;
    }
    if (prev) {
        const idx = rows.findIndex((row) => row.kind === prev.kind && row.worktree === prev.worktree && row.path === prev.path);
        if (idx >= 0) {
            st.fileCursor = idx;
            return;
        }
    }
    syncFileCursor();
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
        const visibleFile = treeRows().find((row) => row.kind === "file");
        if (visibleFile) {
            st.selected = { worktree: visibleFile.worktree, path: visibleFile.path };
            st.line = 0;
            st.col = 0;
            st.visualAnchor = null;
            return;
        }
        const visible = st.worktrees.filter((wt) => !st.collapsed.has(wt.path) && wt.files.length > 0);
        const candidates = visible.length > 0 ? visible : st.worktrees.filter((wt) => wt.files.length > 0);
        for (const wt of candidates) {
            st.selected = { worktree: wt.path, path: wt.files[0].path };
            st.line = 0;
            st.col = 0;
            st.visualAnchor = null;
            expandAncestors(wt.path, wt.files[0].path);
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

    function openFileAtCursor(): void {
        const rows = treeRows();
        if (rows.length === 0) return;
        const idx = Math.max(0, Math.min(st.fileCursor, rows.length - 1));
        const row = rows[idx];
        st.fileCursor = idx;
        if (row.kind === "dir") {
            toggleDir(row.worktree, row.path);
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

    function buildWorktrees(task: CubbyTask, res: CubbyReview): ReviewWorktree[] {
        const byPath = new Map(task.worktrees.map((w) => [w.path, w.name]));
        return res.worktrees.map((wt) => ({
            path: wt.path,
            name: byPath.get(wt.path) || wt.path.split("/").pop() || wt.path,
            ok: wt.ok,
            error: wt.error,
            branch: wt.branch,
            files: parsePatch(wt.path, byPath.get(wt.path) || wt.path, wt.patch),
        }));
    }

    function worktreesSignature(worktrees: ReviewWorktree[]): string {
        let h = 2166136261;
        const add = (value: string) => {
            for (let i = 0; i < value.length; i++) {
                h ^= value.charCodeAt(i);
                h = Math.imul(h, 16777619);
            }
            h ^= 31;
            h = Math.imul(h, 16777619);
        };
        for (const wt of worktrees) {
            add(wt.path);
            add(wt.ok ? "1" : "0");
            add(wt.error || "");
            add(wt.branch || "");
            for (const file of wt.files) {
                add(file.path);
                add(file.status);
                for (const hunk of file.hunks) add(hunk.header);
                for (const line of file.lines) {
                    add(line.kind);
                    add(String(line.oldNo));
                    add(String(line.newNo));
                    add(line.text);
                }
            }
        }
        return String(h >>> 0);
    }

    function applyWorktrees(next: ReviewWorktree[]): void {
        const prevFile = currentFile();
        const prevLine = prevFile && prevFile.lines.length > 0 ? prevFile.lines[Math.max(0, Math.min(st.line, prevFile.lines.length - 1))] : null;
        const prevSide = prevLine ? lineSide(prevLine) : null;
        const prevNum = prevLine && prevSide ? lineNumber(prevLine, prevSide) : null;
        const rowsBefore = treeRows();
        const prevCursor = rowsBefore.length > 0 ? rowsBefore[Math.max(0, Math.min(st.fileCursor, rowsBefore.length - 1))] : null;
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
            restoreFileCursor(prevCursor);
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
        st.collapsed.delete(j.worktree);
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

    function editOrCreateCommentAtCursor(): void {
        const file = currentFile();
        const line = currentLine();
        if (file && line) {
            const a = st.visualAnchor === null ? st.line : Math.min(st.visualAnchor, st.line);
            const b = st.visualAnchor === null ? st.line : Math.max(st.visualAnchor, st.line);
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
            cancelEditor();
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

    function cancelEditor(): void {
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
        const text = formatReview(native.state().task);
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
        st.collapsed.delete(match.worktree);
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

    function handleKey(ev: ComposerKeyEvent): boolean {
        const key = ev.key;
        if (st.editing) {
            if (key === "Escape") {
                cancelEditor();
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
            toggleFocus();
            return true;
        }
        if (st.pending === "w") {
            st.pending = "";
            if (lower === "h" || key === "ArrowLeft") setFocus("files");
            else if (lower === "l" || key === "ArrowRight") setFocus("diff");
            else if (lower === "w") toggleFocus();
            else fire();
            return true;
        }
        if (ctrl && lower === "w") {
            st.pending = "w";
            fire();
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
            st.message = "Tab/S-Tab switch pane · C-w h/l · Space b file panel · files: j/k gg/G C-d/u Enter · diff: j/k gg/G v c add/edit d gd []c · r or Space r: c/d/C/r/l/h/o/i · leader shift F fullscreen · q abort · Q submit";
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
        if (st.focus === "files") {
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
            return false;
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

    extra.OnPanelKey(handleKey);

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

    function renderCommentCard(view: View, comment: ReviewComment, key: string, maxW: number): UiNode {
        const isEditing = st.editing !== null && st.editing.commentId === comment.id;
        return ui.col({ key: `${key}-slot`, w: "full", maxW, minW: 0, pl: 100, pr: 16, my: 4 }, [
            ui.col(
                {
                    key,
                    w: "full",
                    minW: 0,
                    shrink: true,
                    px: 12,
                    py: 10,
                    gap: 8,
                    radius: 8,
                    fill: "surface-1",
                    border: "border-base",
                    borderWidth: 1,
                    shadow: "raised",
                },
                [
                    ui.row(
                        { w: "full", minW: 0, gap: 8, align: "center" },
                        [
                            ui.text(`Comment ${comment.id} · ${comment.path}:${comment.lineStart}${comment.lineEnd !== comment.lineStart ? `-${comment.lineEnd}` : ""}`, {
                                ...T_SMALL,
                                grow: 1,
                                shrink: true,
                                minW: 0,
                                truncate: true,
                            }),
                            ui.box(
                                { role: "button", px: 8, py: 3, radius: 5, hover: "surface-hover", cursor: "pointer", onPress: view.Handler(() => editComment(comment)) },
                                [ui.text("Edit", T_SMALL)],
                            ),
                            ui.box(
                                {
                                    role: "button",
                                    px: 8,
                                    py: 3,
                                    radius: 5,
                                    hover: "surface-hover",
                                    cursor: "pointer",
                                    onPress: view.Handler(() => {
                                        st.comments = st.comments.filter((c) => c.id !== comment.id);
                                        if (st.editing && st.editing.commentId === comment.id) {
                                            st.editing = null;
                                            native.act("pluginFieldBlur", {});
                                        }
                                        fire();
                                    }),
                                },
                                [ui.text("Delete", T_SMALL)],
                            ),
                        ],
                    ),
                    isEditing ? ui.text(vimLabel(), { ...T_FAINT, mono: true }) : null,
                    isEditing
                        ? ui.field({
                              editor,
                              key: `${key}-field`,
                              w: "full",
                              multiline: true,
                              mono: true,
                              placeholder:
                                  vimBuf.mode === "normal"
                                      ? "NORMAL · Enter: save · Esc: discard · i: edit"
                                      : "Write feedback… (Esc: normal · Mod+Enter: save)",
                              keys: ["Escape", "Mod+Enter", "Any", "Tab", "Shift+Tab"],
                              onKey: view.Handler((ev: UiEvent) => handleEditorKey(ev)),
                          })
                        : ui.markdown({ source: comment.comment, w: "full", size: "normal", color: "text-chrome" }),
                ],
            ),
        ]);
    }

    function renderNewEditor(view: View, editing: Editing, key: string, maxW: number): UiNode {
        return ui.col({ key: `${key}-slot`, w: "full", maxW, minW: 0, pl: 100, pr: 16, my: 4 }, [
            ui.col(
                {
                    key,
                    w: "full",
                    minW: 0,
                    shrink: true,
                    px: 12,
                    py: 10,
                    gap: 8,
                    radius: 8,
                    fill: "surface-1",
                    border: "accent",
                    borderWidth: 1,
                    shadow: "raised",
                },
                [
                    ui.row(
                        { w: "full", minW: 0, gap: 8, align: "center" },
                        [
                            ui.text(
                                `New comment · ${editing.path}:${editing.lineStart}${editing.lineEnd !== editing.lineStart ? `-${editing.lineEnd}` : ""}`,
                                { ...T_SMALL, grow: 1, shrink: true, minW: 0, truncate: true },
                            ),
                        ],
                    ),
                    ui.text(vimLabel(), { ...T_FAINT, mono: true }),
                    ui.field({
                        editor,
                        key: `${key}-field`,
                        w: "full",
                        multiline: true,
                        mono: true,
                        placeholder:
                            vimBuf.mode === "normal"
                                ? "NORMAL · Enter: save · Esc: discard · i: edit"
                                : "Write feedback… (Esc: normal · Mod+Enter: save)",
                        keys: ["Escape", "Mod+Enter", "Any", "Tab", "Shift+Tab"],
                        onKey: view.Handler((ev: UiEvent) => handleEditorKey(ev)),
                    }),
                ],
            ),
        ]);
    }

    function renderDiff(view: View, file: ReviewFile, viewportWidth: number): UiNode {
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
                            h: HUNK_H,
                            px: 12,
                            align: "center",
                            fill: "surface-1",
                        },
                        [ui.text(header, { ...T_MONO_SMALL, truncate: true, color: "text-weak" })],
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
                i === st.line;
            let fill: Color | undefined;
            if (selected || inVisual) fill = "surface-selected";
            else if (st.highlight && line.kind === "add") fill = "status-success-bg";
            else if (st.highlight && line.kind === "del") fill = "status-danger-bg";
            const marker = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
            const markerColor: Color = line.kind === "add" ? "status-success" : line.kind === "del" ? "status-danger" : "text-weaker";
            const lineChildren: UiNode[] = [
                ui.text(line.oldNo !== null ? String(line.oldNo) : "", {
                    key: `old-${i}`,
                    w: 40,
                    size: 12,
                    color: "text-weaker",
                    mono: true,
                    tabular: true,
                    lineHeight: 24,
                    noWrap: true,
                    textAlign: "end",
                }),
                ui.text(line.newNo !== null ? String(line.newNo) : "", {
                    key: `new-${i}`,
                    w: 40,
                    size: 12,
                    color: "text-weaker",
                    mono: true,
                    tabular: true,
                    lineHeight: 24,
                    noWrap: true,
                    textAlign: "end",
                }),
                ui.text(marker, { key: `mark-${i}`, w: 16, size: 12, color: markerColor, mono: true }),
                ui.box(
                    {
                        key: `comment-pin-${i}`,
                        w: 22,
                        h: 22,
                        center: true,
                        radius: 5,
                        role: "button",
                        label: "Add comment",
                        hover: "surface-hover",
                        cursor: "pointer",
                        onPress: view.Handler(() => {
                            st.line = i;
                            const l = file.lines[i];
                            st.col = clampCol(l.text, st.col);
                            st.visualAnchor = null;
                            editOrCreateCommentAtCursor();
                        }),
                    },
                    [ui.text(comment ? "●" : "+", { size: 13, color: comment ? "text-interactive" : "text-weaker" })],
                ),
                ui.text(line.text, {
                    key: `code-${i}`,
                    ...T_MONO,
                    grow: 1,
                    shrink: true,
                    minW: 0,
                    noWrap: true,
                }),
            ];
            children.push(
                ui.row(
                    {
                        key: `line-${i}`,
                        w: "full",
                        h: LINE_H,
                        px: 4,
                        gap: 6,
                        align: "center",
                        fill,
                        hover: "surface-hover",
                        hoverTransition: "instant",
                        onPress: view.Handler(() => {
                            selectLine(i, 0);
                            fire();
                        }),
                    },
                    lineChildren,
                ),
            );
            if (comment) {
                children.push(renderCommentCard(view, comment, `comment-${comment.id}-${i}`, viewportWidth));
            } else if (editingHere && st.editing) {
                children.push(renderNewEditor(view, st.editing, `editor-inline-new-${i}`, viewportWidth));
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

    function renderSplitDiff(view: View, file: ReviewFile, viewportWidth: number): UiNode {
        const rows = buildSplitRows(file);
        const children: UiNode[] = [];
        const visual = st.visualAnchor === null ? null : [Math.min(st.visualAnchor, st.line), Math.max(st.visualAnchor, st.line)];
        let lastHunk = -2;
        const cell = (side: Side, line: DiffLine | null, index: number | null, rowKey: string): UiNode => {
            if (!line || index === null) return ui.row({ key: `${rowKey}-${side}-empty`, grow: 1, minW: 0, h: LINE_H }, []);
            const num = lineNumber(line, side);
            const hasComment = commentsOnLine(file, line).length > 0;
            const selected = index === st.line;
            const inVisual = visual !== null && index >= visual[0] && index <= visual[1];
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
                    h: LINE_H,
                    px: 4,
                    gap: 6,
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
                        w: 36,
                        size: 12,
                        color: "text-weaker",
                        mono: true,
                        tabular: true,
                        lineHeight: 24,
                        noWrap: true,
                        textAlign: "end",
                    }),
                    ui.box(
                        {
                            w: 22,
                            h: 22,
                            center: true,
                            radius: 5,
                            role: "button",
                            label: "Add comment",
                            hover: "surface-hover",
                            cursor: "pointer",
                            onPress: view.Handler(() => {
                                st.line = index;
                                const l = file.lines[index];
                                st.col = clampCol(l.text, st.col);
                                st.visualAnchor = null;
                                editOrCreateCommentAtCursor();
                            }),
                        },
                        [ui.text(hasComment ? "●" : "+", { size: 13, color: hasComment ? "text-interactive" : "text-weaker" })],
                    ),
                    ui.text(marker, { w: 14, size: 12, color: markerColor, mono: true }),
                    ui.text(line.text, {
                        ...T_MONO,
                        grow: 1,
                        shrink: true,
                        minW: 0,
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
                    ui.row({ key: `split-hunk-${r}`, w: "full", h: HUNK_H, px: 12, align: "center", fill: "surface-1" }, [
                        ui.text(header, { ...T_MONO_SMALL, color: "text-weak", truncate: true }),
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
                        h: LINE_H,
                        gap: 0,
                        align: "center",
                        fill: selected || inVisual ? "surface-selected" : undefined,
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

    function renderTreeNodes(view: View, wt: ReviewWorktree, node: DirNode, depth: number, indices: Map<string, number>): UiNode[] {
        const out: UiNode[] = [];
        for (const dir of sortedDirs(node)) {
            const collapsed = isDirCollapsed(wt.path, dir.path);
            const index = indices.get(`${wt.path}\u0000${dir.path}`);
            const focused = st.focus === "files" && index !== undefined && index === st.fileCursor;
            out.push(
                ui.row(
                    {
                        key: `dir-${wt.path}-${dir.path}`,
                        w: "full",
                        h: FILE_ROW_H,
                        pl: 6 + depth * TREE_INDENT,
                        pr: 6,
                        gap: 4,
                        align: "center",
                        radius: 6,
                        fill: focused ? "accent-subtle" : undefined,
                        role: "button",
                        label: `${collapsed ? "Expand" : "Collapse"} ${dir.name}`,
                        hover: "surface-hover",
                        hoverTransition: "instant",
                        cursor: "pointer",
                        onPress: view.Handler(() => {
                            native.act("blurComposer", {});
                            toggleDir(wt.path, dir.path);
                            fire();
                        }),
                    },
                    [
                        ui.icon(collapsed ? "chevron-right" : "chevron-down", { size: 12, color: "icon-weak" }),
                        ui.text(dir.name, {
                            size: 13,
                            weight: "medium",
                            color: focused ? "text-strong" : "text-chrome",
                            grow: 1,
                            shrink: true,
                            minW: 0,
                            truncate: true,
                        }),
                    ],
                ),
            );
            if (!collapsed) {
                out.push(
                    ui.col(
                        {
                            key: `dir-children-${wt.path}-${dir.path}`,
                            w: "full",
                            gap: 1,
                            enter: "fade slide-down",
                            exit: "fade slide-up",
                        },
                        renderTreeNodes(view, wt, dir, depth + 1, indices),
                    ),
                );
            }
        }
        for (const file of sortedFiles(node)) {
            const active = st.selected !== null && st.selected.worktree === wt.path && st.selected.path === file.path;
            const index = indices.get(`${wt.path}\u0000${file.path}`);
            const focused = st.focus === "files" && index !== undefined && index === st.fileCursor;
            const count = st.comments.filter((c) => c.worktree === wt.path && c.path === file.path).length;
            const statusLetter = file.status === "added" ? "A" : file.status === "deleted" ? "D" : file.status === "renamed" ? "R" : "M";
            out.push(
                ui.row(
                    {
                        key: `file-${wt.path}-${file.path}`,
                        w: "full",
                        h: FILE_ROW_H,
                        pl: 6 + depth * TREE_INDENT,
                        pr: 6,
                        gap: 4,
                        align: "center",
                        radius: 6,
                        fill: focused ? "accent-subtle" : active ? "surface-selected" : undefined,
                        hover: "surface-hover",
                        hoverTransition: "instant",
                        cursor: "pointer",
                        onPress: view.Handler(() => selectFile(wt.path, file.path)),
                    },
                    [
                        ui.text(statusLetter, {
                            size: 12,
                            weight: "medium",
                            color: file.status === "added" ? "status-success" : file.status === "deleted" ? "status-danger" : "text-weak",
                            w: 10,
                            textAlign: "center",
                        }),
                        ui.text(baseName(file.path), {
                            size: 13,
                            color: active || focused ? "text-strong" : "text-chrome",
                            grow: 1,
                            shrink: true,
                            minW: 0,
                            truncate: true,
                        }),
                        ui.text(count > 0 ? `●${count}` : "", {
                            w: 18,
                            size: 12,
                            color: "text-interactive",
                            tabular: true,
                            textAlign: "end",
                            noWrap: true,
                        }),
                        ui.text(`+${file.additions}`, {
                            w: 38,
                            size: 12,
                            color: "status-success",
                            tabular: true,
                            textAlign: "end",
                            noWrap: true,
                        }),
                        ui.text(`-${file.deletions}`, {
                            w: 38,
                            size: 12,
                            color: "status-danger",
                            tabular: true,
                            textAlign: "end",
                            noWrap: true,
                        }),
                    ],
                ),
            );
        }
        return out;
    }

    function sidebarWidth(panelWidth: number, fullscreen: boolean): number {
        return fullscreen
            ? Math.max(160, Math.min(300, Math.round(panelWidth * 0.22)))
            : Math.max(240, Math.min(300, Math.round(panelWidth * 0.34)));
    }

    function renderSidebar(view: View, panelWidth: number, fullscreen: boolean): UiNode {
        const width = sidebarWidth(panelWidth, fullscreen);
        const rows: UiNode[] = [];
        const entries = treeRows();
        const indices = new Map<string, number>();
        for (let i = 0; i < entries.length; i++) indices.set(`${entries[i].worktree}\u0000${entries[i].path}`, i);
        for (const wt of st.worktrees) {
            const canCollapse = wt.ok && wt.files.length > 0;
            const collapsed = canCollapse && st.collapsed.has(wt.path);
            const active = st.selected !== null && st.selected.worktree === wt.path;
            const additions = wt.files.reduce((n, f) => n + f.additions, 0);
            const deletions = wt.files.reduce((n, f) => n + f.deletions, 0);
            const countLabel = `${wt.files.length} file${wt.files.length === 1 ? "" : "s"}`;
            const summary = canCollapse
                ? ui.row({ w: "full", gap: 6, align: "center", pl: 16 }, [
                      wt.branch
                          ? ui.text(wt.branch, { ...T_FAINT, grow: 1, shrink: true, minW: 0, truncate: true })
                          : ui.box({ grow: 1 }),
                      ui.text(`+${additions}`, { ...T_FAINT, color: "status-success", tabular: true, noWrap: true, shrink: false }),
                      ui.text(`-${deletions}`, { ...T_FAINT, color: "status-danger", tabular: true, noWrap: true, shrink: false }),
                  ])
                : wt.branch
                  ? ui.text(wt.branch, { ...T_FAINT, truncate: true })
                  : null;
            rows.push(
                ui.col(
                    {
                        key: `wt-${wt.path}`,
                        w: "full",
                        px: 6,
                        py: 5,
                        gap: 2,
                        fill: collapsed && active ? "surface-selected" : "surface-1",
                        radius: 6,
                        role: canCollapse ? "button" : undefined,
                        label: canCollapse ? `${collapsed ? "Expand" : "Collapse"} ${wt.name}` : undefined,
                        hover: canCollapse ? "surface-hover" : undefined,
                        hoverTransition: canCollapse ? "instant" : undefined,
                        cursor: canCollapse ? "pointer" : undefined,
                        onPress: canCollapse
                            ? view.Handler(() => {
                                  native.act("blurComposer", {});
                                  toggleCollapsed(wt.path);
                                  fire();
                              })
                            : undefined,
                    },
                    [
                        ui.row({ w: "full", gap: 4, align: "center" }, [
                            canCollapse ? ui.icon(collapsed ? "chevron-right" : "chevron-down", { size: 12, color: "icon-weak" }) : null,
                            ui.text(wt.name, { ...T_MED, grow: 1, shrink: true, minW: 0, truncate: true }),
                            canCollapse ? ui.text(countLabel, { ...T_FAINT, tabular: true, noWrap: true, shrink: false }) : null,
                        ]),
                        summary,
                    ],
                ),
            );
            if (!wt.ok) {
                rows.push(ui.text(wt.error || "Failed to read changes", { ...T_SMALL, color: "status-danger", px: 8, py: 6, wrap: true }));
                continue;
            }
            if (wt.files.length === 0) {
                rows.push(ui.text("No changes", { ...T_FAINT, px: 8, py: 6 }));
                continue;
            }
            if (collapsed) continue;
            rows.push(
                ui.col(
                    {
                        key: `wt-tree-${wt.path}`,
                        w: "full",
                        gap: 1,
                        enter: "fade slide-down",
                        exit: "fade slide-up",
                    },
                    renderTreeNodes(view, wt, buildDirTree(wt.files), 0, indices),
                ),
            );
        }
        return ui.frame(
            {
                key: "task-review-sidebar",
                direction: "col",
                w: width,
                h: "full",
                minH: 0,
                scrollY: true,
                borderSides: [0, 1, 0, 0],
                border: st.focus === "files" ? "accent" : "border-base",
                fill: "bg-weak",
                px: 4,
                py: 4,
                gap: 1,
            },
            rows,
        );
    }

    function renderFileHeader(file: ReviewFile): UiNode {
        const letter = file.status === "added" ? "A" : file.status === "deleted" ? "D" : file.status === "renamed" ? "R" : "M";
        const statusColor: Color = file.status === "added" ? "status-success" : file.status === "deleted" ? "status-danger" : "text-weak";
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
                ui.text(letter, { size: 12, weight: "medium", color: statusColor, w: 14, textAlign: "center" }),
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
            const fullscreen = !!state.panelFullscreen;
            const panelWidth = typeof props.width === "number" && props.width > 0 ? props.width : 640;
            const diffWidth = Math.max(0, panelWidth - sidebarWidth(panelWidth, fullscreen));
            const body =
                !task || task.worktrees.length === 0 || st.worktrees.length === 0
                    ? renderEmpty(task)
                    : file
                      ? ui.col({ key: "task-review-file", w: "full", grow: 1, minH: 0, minW: 0 }, [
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
                        renderSidebar(view, panelWidth, fullscreen),
                        ui.col({ key: "task-review-diff", grow: 1, minH: 0, minW: 0 }, [body]),
                    ]),
                ],
            );
        },
    });
});
