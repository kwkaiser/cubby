import ui from "@opencode/ui";
import native from "@cubby/native";
import { commentsFor } from "./comments";
import type { ReviewWorktree } from "./patch";
import { placeCursor, selectFile, setCollapsed } from "./selection";
import { findWorktree, st, treeRows } from "./state";
import type { ReviewWindow } from "./state";
import { FILE_ROW_H, statusMark, T_FAINT, T_SMALL, TREE_INDENT } from "./style";
import { rowKey } from "./tree";
import type { TreeRow } from "./tree";

function pressRow(win: ReviewWindow, row: TreeRow): void {
    native.act("blurComposer", {});
    if (row.kind === "file") {
        selectFile(win, row.worktree, row.path);
        return;
    }
    st.focus = "files";
    placeCursor(row);
    if (row.expandable) setCollapsed(row.worktree, row.path, !row.collapsed);
    win.fire();
}

function renderChevron(row: TreeRow): UiNode {
    return ui.box({ w: 16, h: FILE_ROW_H, center: true, shrink: false }, [
        row.expandable ? ui.icon(row.collapsed ? "chevron-right" : "chevron-down", { size: 12, color: "icon-weak" }) : null,
    ]);
}

function renderCount(text: string, color: Color): UiNode {
    return ui.text(text, { size: 12, color, tabular: true, noWrap: true, shrink: false });
}

function renderRepoRow(win: ReviewWindow, view: View, row: TreeRow, wt: ReviewWorktree, focused: boolean, first: boolean): UiNode {
    const active = row.collapsed && st.selected !== null && st.selected.worktree === wt.path;
    return ui.col(
        {
            key: rowKey(row),
            w: "full",
            pr: 8,
            py: 4,
            mt: first ? 0 : 10,
            mb: 2,
            fill: focused ? "accent-subtle" : active ? "surface-selected" : "surface-2",
            radius: 6,
            role: "button",
            label: row.expandable ? `${row.collapsed ? "Expand" : "Collapse"} ${wt.name}` : wt.name,
            hover: "surface-hover",
            hoverTransition: "instant",
            cursor: "pointer",
            onPress: view.Handler(() => pressRow(win, row)),
        },
        [
            ui.row({ w: "full", gap: 4, align: "center" }, [
                renderChevron(row),
                ui.icon("cube", { size: 14, color: "icon-strong" }),
                ui.text(wt.name, { size: 14, weight: "semibold", color: "text-strong", grow: 1, shrink: true, minW: 0, truncate: true }),
                renderCount(`${wt.files.length} file${wt.files.length === 1 ? "" : "s"}`, "text-weak"),
            ]),
            wt.branch ? ui.text(wt.branch, { ...T_FAINT, pl: 38, truncate: true }) : null,
        ],
    );
}

function renderTreeRow(win: ReviewWindow, view: View, row: TreeRow, focused: boolean): UiNode {
    const file = row.file;
    const active = file !== null && st.selected !== null && st.selected.worktree === row.worktree && st.selected.path === row.path;
    const guides = Array.from({ length: row.depth }, (_, i) =>
        ui.row({ key: `guide-${i}`, w: TREE_INDENT, h: FILE_ROW_H, pl: 8, shrink: false }, [ui.box({ w: 1, h: FILE_ROW_H, fill: "border-strong" })]),
    );
    const mark = file ? statusMark(file) : null;
    const comments = file ? commentsFor(file).length : 0;
    return ui.row(
        {
            key: rowKey(row),
            w: "full",
            h: FILE_ROW_H,
            pr: 8,
            gap: 0,
            align: "center",
            radius: 6,
            fill: focused ? "accent-subtle" : active ? "surface-selected" : undefined,
            role: "button",
            label: file ? row.name : `${row.collapsed ? "Expand" : "Collapse"} ${row.name}`,
            hover: "surface-hover",
            hoverTransition: "instant",
            cursor: "pointer",
            onPress: view.Handler(() => pressRow(win, row)),
        },
        [
            ...guides,
            file ? null : renderChevron(row),
            ui.box({ w: 18, h: FILE_ROW_H, center: true, shrink: false }, [
                mark ? ui.text(mark.letter, { size: 12, weight: "bold", mono: true, color: mark.color }) : ui.icon("folder", { size: 14, color: "icon-base" }),
            ]),
            ui.text(row.name, {
                size: 13,
                weight: file ? "regular" : "medium",
                color: active || focused ? "text-strong" : file ? "text-chrome" : "text-muted",
                pl: 4,
                grow: 1,
                shrink: true,
                minW: 0,
                truncate: true,
            }),
            file
                ? ui.row({ gap: 6, align: "center", shrink: false }, [
                      comments > 0 ? renderCount(`●${comments}`, "text-interactive") : null,
                      file.additions > 0 ? renderCount(`+${file.additions}`, "status-success") : null,
                      file.deletions > 0 ? renderCount(`-${file.deletions}`, "status-danger") : null,
                  ])
                : null,
        ],
    );
}

export function sidebarWidth(panelWidth: number): number {
    return Math.max(220, Math.min(380, Math.round(panelWidth * 0.25)));
}

export function renderSidebar(win: ReviewWindow, view: View, panelWidth: number): UiNode {
    const nodes: UiNode[] = [];
    treeRows().forEach((row, i) => {
        const focused = st.focus === "files" && i === st.fileCursor;
        if (row.kind !== "repo") {
            nodes.push(renderTreeRow(win, view, row, focused));
            return;
        }
        const wt = findWorktree(row.worktree);
        if (!wt) return;
        nodes.push(renderRepoRow(win, view, row, wt, focused, i === 0));
        if (!wt.ok) nodes.push(ui.text(wt.error || "Failed to read changes", { ...T_SMALL, color: "status-danger", px: 8, py: 6, wrap: true }));
        else if (wt.files.length === 0) nodes.push(ui.text("No changes", { ...T_FAINT, pl: 38, py: 4 }));
    });
    return ui.frame(
        {
            key: "task-review-sidebar",
            direction: "col",
            w: sidebarWidth(panelWidth),
            h: "full",
            minH: 0,
            scrollY: true,
            borderSides: [0, 1, 0, 0],
            border: st.focus === "files" ? "accent" : "border-base",
            fill: "bg-weak",
            px: 6,
            py: 6,
            gap: 0,
        },
        nodes,
    );
}
