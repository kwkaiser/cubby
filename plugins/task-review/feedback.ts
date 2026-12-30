import type { LineKind, Side } from "./patch";

export interface ReviewComment {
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

function xmlAttr(value: string): string {
    return value.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function xmlText(value: string): string {
    return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

export function formatReview(task: CubbyTask | null, comments: ReviewComment[]): string {
    const lines: string[] = [];
    lines.push("<review" + (task ? ` task="${xmlAttr(task.topic)}" branch="${xmlAttr(task.branch)}" base="${xmlAttr(task.base)}"` : "") + ">");
    const groups = new Map<string, ReviewComment[]>();
    for (const c of comments) {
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
        "  - Please address each of the specified items and describe the changes made for each item with no more than two bullets.\n" +
        "  - If multiple comments are roughly equivalent, consolidate the feedback into one response.\n";
    const body = lines.join("\n");
    const longest = Math.max(0, ...(body.match(/`+/g) || []).map((run) => run.length));
    const fence = "`".repeat(Math.max(3, longest + 1));
    return `${preamble}\n${fence}\n${body}\n${fence}\n`;
}
