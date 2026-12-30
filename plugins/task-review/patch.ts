export type Side = "old" | "new";
export type LineKind = "context" | "add" | "del";

export interface DiffLine {
    kind: LineKind;
    oldNo: number | null;
    newNo: number | null;
    text: string;
    hunk: number;
}

export interface DiffHunk {
    header: string;
}

export interface ReviewFile {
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

export interface ReviewWorktree {
    path: string;
    name: string;
    ok: boolean;
    error: string | null;
    branch: string | null;
    files: ReviewFile[];
}

export function parsePatch(worktree: string, worktreeName: string, patch: string): ReviewFile[] {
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

export function lineNumber(line: DiffLine, side: Side): number | null {
    return side === "old" ? line.oldNo : line.newNo;
}

export function lineSide(line: DiffLine): Side {
    return line.kind === "del" ? "old" : "new";
}

export function buildWorktrees(task: CubbyTask, res: CubbyReview): ReviewWorktree[] {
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

export function worktreesSignature(worktrees: ReviewWorktree[]): string {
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

export interface SplitRow {
    left: DiffLine | null;
    right: DiffLine | null;
    leftIndex: number | null;
    rightIndex: number | null;
}

export function buildSplitRows(file: ReviewFile): SplitRow[] {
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
