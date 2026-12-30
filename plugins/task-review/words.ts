export function isWordChar(c: string | undefined): boolean {
    return c !== undefined && /[A-Za-z0-9_$]/.test(c);
}

export function wordAt(text: string, col: number): string {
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

export function clampCol(text: string, col: number): number {
    if (text.length === 0) return 0;
    return Math.max(0, Math.min(col, text.length - 1));
}
