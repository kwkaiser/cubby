import ui from "@opencode/ui";
import native from "@cubby/native";
import { st } from "./state";
import type { ReviewWindow } from "./state";
import { FILE_ROW_H, T_SMALL, T_TITLE } from "./style";

export function renderHeader(win: ReviewWindow, view: View, task: CubbyTask | null): UiNode {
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
                        win.fire();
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
                        win.fire();
                    }),
                }),
                chip("highlight-toggle", st.highlight ? "Highlight" : "Plain", () => {
                    st.highlight = !st.highlight;
                    win.fire();
                }, st.highlight),
            ]),
            st.message ? ui.text(st.message, { key: "task-review-message", ...T_SMALL, wrap: true }) : null,
        ],
    );
}
