import type { ReviewFile } from "./patch";

export const T_TITLE = { size: 14, weight: "medium", color: "text-strong" } as const;
export const T_MED = { size: 13, weight: "medium", color: "text-strong" } as const;
export const T_BODY_MUTED = { size: 13, color: "text-weak" } as const;
export const T_SMALL = { size: 12, color: "text-weak" } as const;
export const T_FAINT = { size: 12, color: "text-weaker" } as const;
export const T_MONO = { size: 13, mono: true, color: "text-chrome", lineHeight: 24 } as const;
export const T_MONO_SMALL = { size: 12, mono: true, color: "text-weak", lineHeight: 18 } as const;
export const LINE_H = 24;
export const FILE_ROW_H = 28;
export const HUNK_H = 24;
export const FILE_HEADER_H = 36;
export const TREE_INDENT = 18;

export function statusMark(file: ReviewFile): { letter: string; color: Color } {
    if (file.status === "added") return { letter: "A", color: "status-success" };
    if (file.status === "deleted") return { letter: "D", color: "status-danger" };
    if (file.status === "renamed") return { letter: "R", color: "status-info" };
    return { letter: "M", color: "status-warning" };
}
