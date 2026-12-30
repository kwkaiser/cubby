function isWord(c: string): boolean {
    return /[A-Za-z0-9_]/.test(c);
}

export function isSpace(c: string): boolean {
    return c === " " || c === "\t" || c === "\n";
}

export function kind(c: string | undefined, big: boolean): number {
    if (c === undefined || isSpace(c)) return 0;
    if (big) return 1;
    return isWord(c) ? 1 : 2;
}

export function lineStart(t: string, i: number): number {
    const n = t.lastIndexOf("\n", i - 1);
    return n < 0 ? 0 : n + 1;
}

export function lineEnd(t: string, i: number): number {
    const n = t.indexOf("\n", i);
    return n < 0 ? t.length : n;
}

export function lastChar(t: string, i: number): number {
    const s = lineStart(t, i);
    const e = lineEnd(t, i);
    return e > s ? e - 1 : s;
}

export function clampNormal(t: string, i: number): number {
    if (i <= 0) return 0;
    if (i >= t.length) return Math.max(0, lastChar(t, t.length));
    if (t[i] === "\n" && i > lineStart(t, i)) return i - 1;
    return i;
}

export function nextWord(t: string, i: number, big: boolean): number {
    const k = kind(t[i], big);
    let j = i;
    if (k !== 0) while (j < t.length && kind(t[j], big) === k) j++;
    while (j < t.length && isSpace(t[j])) j++;
    return j;
}

export function prevWord(t: string, i: number, big: boolean): number {
    let j = i - 1;
    while (j > 0 && isSpace(t[j])) j--;
    const k = kind(t[j], big);
    while (j > 0 && kind(t[j - 1], big) === k && k !== 0) j--;
    return Math.max(0, j);
}

export function wordEnd(t: string, i: number, big: boolean): number {
    let j = i + 1;
    while (j < t.length && isSpace(t[j])) j++;
    const k = kind(t[j], big);
    while (j + 1 < t.length && kind(t[j + 1], big) === k) j++;
    return Math.min(j, Math.max(0, t.length - 1));
}

export function firstNonBlank(t: string, i: number): number {
    let j = lineStart(t, i);
    const e = lineEnd(t, i);
    while (j < e && (t[j] === " " || t[j] === "\t")) j++;
    return j;
}

export function vertical(t: string, i: number, delta: number): number {
    const col = i - lineStart(t, i);
    let s = lineStart(t, i);
    if (delta > 0) {
        for (let n = 0; n < delta; n++) {
            const e = lineEnd(t, s);
            if (e >= t.length) break;
            s = e + 1;
        }
    } else {
        for (let n = 0; n < -delta; n++) {
            if (s === 0) break;
            s = lineStart(t, s - 1);
        }
    }
    const e = lineEnd(t, s);
    return Math.min(s + col, e > s ? e - 1 : s);
}

export function findChar(t: string, i: number, ch: string, forward: boolean, till: boolean): number {
    if (forward) {
        const e = lineEnd(t, i);
        const j = t.indexOf(ch, i + 1);
        if (j < 0 || j >= e) return i;
        return till ? j - 1 : j;
    }
    const s = lineStart(t, i);
    const j = t.lastIndexOf(ch, i - 1);
    if (j < s) return i;
    return till ? j + 1 : j;
}
