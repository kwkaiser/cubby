import type { ReviewFile, ReviewWorktree } from "./patch";

export interface TreeRow {
    kind: "repo" | "dir" | "file";
    worktree: string;
    path: string;
    name: string;
    depth: number;
    collapsed: boolean;
    expandable: boolean;
    file: ReviewFile | null;
}

interface DirNode {
    name: string;
    path: string;
    dirs: Map<string, DirNode>;
    files: ReviewFile[];
}

export function dirKey(worktree: string, dir: string): string {
    return `${worktree}\u0000${dir}`;
}

export function parentPath(path: string): string {
    const idx = path.lastIndexOf("/");
    return idx >= 0 ? path.slice(0, idx) : "";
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

function appendTreeRows(rows: TreeRow[], worktree: string, node: DirNode, depth: number, folded: ReadonlySet<string>): void {
    for (const dir of sortedDirs(node)) {
        const collapsed = folded.has(dirKey(worktree, dir.path));
        rows.push({ kind: "dir", worktree, path: dir.path, name: dir.name, depth, collapsed, expandable: true, file: null });
        if (!collapsed) appendTreeRows(rows, worktree, dir, depth + 1, folded);
    }
    for (const file of sortedFiles(node)) {
        rows.push({ kind: "file", worktree, path: file.path, name: baseName(file.path), depth, collapsed: false, expandable: false, file });
    }
}

export function buildRows(worktrees: ReviewWorktree[], folded: ReadonlySet<string>): TreeRow[] {
    const rows: TreeRow[] = [];
    for (const wt of worktrees) {
        const expandable = wt.ok && wt.files.length > 0;
        const collapsed = expandable && folded.has(dirKey(wt.path, ""));
        rows.push({ kind: "repo", worktree: wt.path, path: "", name: wt.name, depth: 0, collapsed, expandable, file: null });
        if (expandable && !collapsed) appendTreeRows(rows, wt.path, buildDirTree(wt.files), 1, folded);
    }
    return rows;
}

export function rowKey(row: TreeRow): string {
    return row.kind === "repo" ? `wt-${row.worktree}` : `${row.kind}-${row.worktree}-${row.path}`;
}
