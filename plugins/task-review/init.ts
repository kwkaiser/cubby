import plugin from "@opencode/plugin";
import ui from "@opencode/ui";
import native from "@cubby/native";
import { renderDiff, renderFileHeader, renderSplitDiff } from "./diff_view";
import { renderHeader } from "./header";
import { handleKey } from "./keys";
import { load, pollRefresh } from "./loading";
import { cursorPosition, revealCursor } from "./selection";
import { renderSidebar, sidebarWidth } from "./sidebar";
import { currentFile, st } from "./state";
import type { ReviewWindow } from "./state";
import { T_BODY_MUTED } from "./style";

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

export default plugin.defineWindow((ctx) => {
    const changed = ctx.CreateSignal();
    const extra = ctx as unknown as CubbyWindowExtras;
    const System = ctx.GetService("System");
    const win: ReviewWindow = {
        editor: ctx.CreateEditor(""),
        polling: false,
        fire: () => changed.Fire(),
        copyText: (text) => System.CopyText(text),
    };

    extra.OnPanelKey((ev) => {
        const before = cursorPosition();
        const handled = handleKey(win, ev);
        if (cursorPosition() !== before) revealCursor();
        return handled;
    });

    void task.spawn(async () => {
        while (!task.signal.aborted) {
            await task.wait(1);
            const state = native.state();
            if (state.panel !== "task") continue;
            const current = state.task || null;
            if (!current || current.worktrees.length === 0) continue;
            await pollRefresh(win, current);
        }
    });

    ctx.AddPanel({
        id: "task",
        title: "Task Review",
        icon: "review",
        render(view: View, props: PanelProps): UiNode {
            changed.Version();
            const state = native.state();
            const task = state.task || null;
            void load(win, task);
            const file = currentFile();
            const panelWidth = typeof props.width === "number" && props.width > 0 ? props.width : 640;
            const diffWidth = Math.max(0, panelWidth - sidebarWidth(panelWidth));
            const body =
                !task || task.worktrees.length === 0 || st.worktrees.length === 0
                    ? renderEmpty(task)
                    : file
                      ? ui.col({ key: `task-review-view-${file.worktree}-${file.path}`, w: "full", grow: 1, minH: 0, minW: 0 }, [
                            renderFileHeader(file),
                            ui.col({ key: "task-review-diff-scroll", w: "full", grow: 1, minH: 0, scrollY: true, scrollX: true, px: 0, py: 0 }, [
                                st.layout === "split" ? renderSplitDiff(win, view, file, diffWidth) : renderDiff(win, view, file, diffWidth),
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
                    renderHeader(win, view, task),
                    ui.row({ key: "task-review-body", w: "full", grow: 1, minH: 0 }, [
                        renderSidebar(win, view, panelWidth),
                        ui.col({ key: "task-review-diff", grow: 1, minH: 0, minW: 0 }, [body]),
                    ]),
                ],
            );
        },
    });
});
