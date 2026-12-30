import ui from "@opencode/ui";
import native from "@cubby/native";
import { commentOnLine, commentsOnLine, editComment, editOrCreateCommentAtCursor, handleEditorKey, isEditingNewAt, lineRange, removeComment, vimBuf, vimLabel } from "./comments";
import type { ReviewComment } from "./feedback";
import { buildSplitRows, lineNumber } from "./patch";
import type { DiffLine, ReviewFile, Side } from "./patch";
import { selectLine } from "./selection";
import { selectedRange, st } from "./state";
import type { Editing, ReviewWindow } from "./state";
import { FILE_HEADER_H, HUNK_H, LINE_H, statusMark, T_FAINT, T_MED, T_MONO, T_MONO_SMALL, T_SMALL } from "./style";
import { clampCol } from "./words";

const MAX_LINE_SPANS = 2000;

function styledLine(text: string, spans: CubbyHighlightSpan[]): UiRichItem[] {
    const items: UiRichItem[] = [];
    let at = 0;
    for (const [start, end, color] of spans) {
        if (start > at) items.push(text.slice(at, start));
        items.push({ text: text.slice(start, end), color });
        at = end;
    }
    if (at < text.length) items.push(text.slice(at));
    return items;
}

const styledFiles = new WeakMap<ReviewFile, (UiRichItem[] | null)[]>();

function styledLines(file: ReviewFile): (UiRichItem[] | null)[] {
    const cached = styledFiles.get(file);
    if (cached) return cached;
    const blocks: string[][] = [];
    const places = file.lines.map((line) => {
        const oldBlock = line.hunk * 2;
        while (blocks.length < oldBlock + 2) blocks.push([]);
        if (line.kind !== "add") blocks[oldBlock].push(line.text);
        if (line.kind !== "del") blocks[oldBlock + 1].push(line.text);
        const block = line.kind === "del" ? oldBlock : oldBlock + 1;
        return { block, row: blocks[block].length - 1 };
    });
    const spans = native.highlight(file.path, blocks.map((block) => block.join("\n")));
    const out = file.lines.map((line, i) => {
        const found = spans[places[i].block]?.[places[i].row];
        return found && found.length > 0 && found.length <= MAX_LINE_SPANS ? styledLine(line.text, found) : null;
    });
    styledFiles.set(file, out);
    return out;
}

function renderCard(key: string, maxW: number, border: Color, title: string, buttons: UiNode[], body: (UiNode | null)[]): UiNode {
    const card = { key, w: "full", minW: 0, shrink: true, px: 12, py: 10, gap: 8, radius: 8, fill: "surface-1", border, borderWidth: 1, shadow: "raised" } as const;
    return ui.col({ key: `${key}-slot`, w: "full", maxW, minW: 0, pl: 100, pr: 16, my: 4 }, [
        ui.col(card, [
            ui.row({ w: "full", minW: 0, gap: 8, align: "center" }, [
                ui.text(title, { ...T_SMALL, grow: 1, shrink: true, minW: 0, truncate: true }),
                ...buttons,
            ]),
            ...body,
        ]),
    ]);
}

function renderEditor(win: ReviewWindow, view: View, key: string): UiNode[] {
    return [
        ui.text(vimLabel(), { ...T_FAINT, mono: true }),
        ui.field({
            editor: win.editor,
            key: `${key}-field`,
            w: "full",
            multiline: true,
            mono: true,
            placeholder: vimBuf.mode === "normal" ? "NORMAL · Enter: save · Esc: discard · i: edit" : "Write feedback… (Esc: normal · Mod+Enter: save)",
            keys: ["Escape", "Mod+Enter", "Any", "Tab", "Shift+Tab"],
            onKey: view.Handler((ev: UiEvent) => handleEditorKey(win, ev)),
        }),
    ];
}

function renderCommentCard(win: ReviewWindow, view: View, comment: ReviewComment, key: string, maxW: number): UiNode {
    const button = (label: string, press: () => void): UiNode =>
        ui.box({ role: "button", px: 8, py: 3, radius: 5, hover: "surface-hover", cursor: "pointer", onPress: view.Handler(press) }, [ui.text(label, T_SMALL)]);
    const isEditing = st.editing !== null && st.editing.commentId === comment.id;
    return renderCard(
        key,
        maxW,
        "border-base",
        `Comment ${comment.id} · ${lineRange(comment)}`,
        [button("Edit", () => editComment(win, comment)), button("Delete", () => removeComment(win, comment))],
        isEditing ? renderEditor(win, view, key) : [ui.markdown({ source: comment.comment, w: "full", size: "normal", color: "text-chrome" })],
    );
}

function renderNewEditor(win: ReviewWindow, view: View, editing: Editing, key: string, maxW: number): UiNode {
    return renderCard(key, maxW, "accent", `New comment · ${lineRange(editing)}`, [], renderEditor(win, view, key));
}

function lineFill(line: DiffLine, selected: boolean): Color | undefined {
    if (selected) return "surface-selected";
    if (!st.highlight || line.kind === "context") return undefined;
    return line.kind === "add" ? "status-success-bg" : "status-danger-bg";
}

function renderLineNumber(num: number | null, w: number, key?: string): UiNode {
    return ui.text(num !== null ? String(num) : "", {
        key,
        w,
        size: 12,
        color: "text-weaker",
        mono: true,
        tabular: true,
        lineHeight: 24,
        noWrap: true,
        textAlign: "end",
    });
}

function renderMarker(line: DiffLine, w: number, key?: string): UiNode {
    const marker = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
    const color: Color = line.kind === "add" ? "status-success" : line.kind === "del" ? "status-danger" : "text-weaker";
    return ui.text(marker, { key, w, size: 12, color, mono: true });
}

function renderCommentPin(win: ReviewWindow, view: View, file: ReviewFile, index: number, key?: string): UiNode {
    const commented = commentOnLine(file, file.lines[index]) !== undefined;
    const press = (): void => {
        st.line = index;
        st.col = clampCol(file.lines[index].text, st.col);
        st.visualAnchor = null;
        editOrCreateCommentAtCursor(win);
    };
    return ui.box(
        { key, w: 22, h: 22, center: true, radius: 5, role: "button", label: "Add comment", hover: "surface-hover", cursor: "pointer", onPress: view.Handler(press) },
        [ui.text(commented ? "●" : "+", { size: 13, color: commented ? "text-interactive" : "text-weaker" })],
    );
}

function renderHunk(file: ReviewFile, hunk: number, key: string): UiNode {
    const header = file.hunks[hunk] ? file.hunks[hunk].header : "";
    return ui.row({ key, w: "full", h: HUNK_H, px: 12, align: "center", fill: "surface-1" }, [
        ui.text(header, { ...T_MONO_SMALL, truncate: true, color: "text-weak" }),
    ]);
}

function renderCode(file: ReviewFile, index: number, key: string): UiNode {
    const props = { key, ...T_MONO, grow: 1, shrink: true, minW: 0, noWrap: true } as const;
    const styled = st.highlight ? styledLines(file)[index] : null;
    return styled ? ui.rich(styled, props) : ui.text(file.lines[index].text, props);
}

export function renderDiff(win: ReviewWindow, view: View, file: ReviewFile, viewportWidth: number): UiNode {
    const children: UiNode[] = [];
    const [from, to] = selectedRange();
    let lastHunk = -2;
    file.lines.forEach((line, i) => {
        if (line.hunk !== lastHunk) {
            lastHunk = line.hunk;
            children.push(renderHunk(file, line.hunk, `hunk-${i}`));
        }
        children.push(
            ui.row(
                {
                    key: `line-${i}`,
                    w: "full",
                    h: LINE_H,
                    px: 4,
                    gap: 6,
                    align: "center",
                    fill: lineFill(line, i >= from && i <= to),
                    hover: "surface-hover",
                    hoverTransition: "instant",
                    onPress: view.Handler(() => {
                        selectLine(i, 0);
                        win.fire();
                    }),
                },
                [
                    renderLineNumber(line.oldNo, 40, `old-${i}`),
                    renderLineNumber(line.newNo, 40, `new-${i}`),
                    renderMarker(line, 16, `mark-${i}`),
                    renderCommentPin(win, view, file, i, `comment-pin-${i}`),
                    renderCode(file, i, `code-${i}`),
                ],
            ),
        );
        const comment = commentOnLine(file, line);
        if (comment) children.push(renderCommentCard(win, view, comment, `comment-${comment.id}-${i}`, viewportWidth));
        else if (st.editing && isEditingNewAt(file, line, i)) children.push(renderNewEditor(win, view, st.editing, `editor-inline-new-${i}`, viewportWidth));
    });
    return ui.col({ key: "review-file-lines", w: "full", gap: 0 }, children);
}

export function renderSplitDiff(win: ReviewWindow, view: View, file: ReviewFile, viewportWidth: number): UiNode {
    const rows = buildSplitRows(file);
    const children: UiNode[] = [];
    const [from, to] = selectedRange();
    let lastHunk = -2;
    const cell = (side: Side, line: DiffLine | null, index: number | null, rowKey: string): UiNode => {
        if (!line || index === null) return ui.row({ key: `${rowKey}-${side}-empty`, grow: 1, minW: 0, h: LINE_H }, []);
        return ui.row(
            {
                key: `${rowKey}-${side}`,
                grow: 1,
                minW: 0,
                h: LINE_H,
                px: 4,
                gap: 6,
                align: "center",
                fill: lineFill(line, index >= from && index <= to),
                hover: "surface-hover",
                hoverTransition: "instant",
                onPress: view.Handler(() => {
                    selectLine(index, 0);
                    win.fire();
                }),
            },
            [
                renderLineNumber(lineNumber(line, side), 36),
                renderCommentPin(win, view, file, index),
                renderMarker(line, 14),
                renderCode(file, index, `${rowKey}-${side}-code`),
            ],
        );
    };
    for (let r = 0; r < rows.length; r++) {
        const row = rows[r];
        const anchor = row.left || row.right;
        if (!anchor) continue;
        if (anchor.hunk !== lastHunk) {
            lastHunk = anchor.hunk;
            children.push(renderHunk(file, anchor.hunk, `split-hunk-${r}`));
        }
        const selected = [row.leftIndex, row.rightIndex].some((index) => index !== null && index >= from && index <= to);
        children.push(
            ui.row(
                {
                    key: `split-row-${r}`,
                    w: "full",
                    h: LINE_H,
                    gap: 0,
                    align: "center",
                    fill: selected ? "surface-selected" : undefined,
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
                children.push(renderCommentCard(win, view, comment, `split-comment-${comment.id}-${r}`, viewportWidth));
            }
            if (isEditingNewAt(file, line, index) && st.editing) {
                children.push(renderNewEditor(win, view, st.editing, `split-editor-new-${r}-${index}`, viewportWidth));
            }
        }
    }
    return ui.col({ key: "review-file-lines-split", w: "full", gap: 0 }, children);
}

export function renderFileHeader(file: ReviewFile): UiNode {
    const mark = statusMark(file);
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
            ui.text(mark.letter, { size: 12, weight: "bold", mono: true, color: mark.color, w: 14, textAlign: "center" }),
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
