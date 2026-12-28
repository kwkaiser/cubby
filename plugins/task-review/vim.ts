export type Mode = "insert" | "normal";
export type Operator = "d" | "c" | "y";
export type ObjectKind = "i" | "a";
export type Pending = "f" | "F" | "t" | "T" | "r" | null;
export type Motion = { to: number; kind: "excl" | "incl" | "line" };
export type Snapshot = { text: string; cursor: number };

export type Buffer = {
    mode: Mode;
    cursor: number;
    count: string;
    op: Operator | null;
    obj: ObjectKind | null;
    pending: Pending;
    gPrefix: boolean;
    reg: { text: string; linewise: boolean };
    undo: Snapshot[];
    redo: Snapshot[];
    insertBase: Snapshot | null;
};

export type Input = {
    key: string;
    text: string;
    shift: boolean;
    ctrl: boolean;
    alt: boolean;
    meta: boolean;
    selAnchor: number;
    selFocus: number;
};

export type Result =
    | { kind: "none" }
    | { kind: "sync"; text: string; cursor: number; mode: Mode }
    | { kind: "commit"; text: string }
    | { kind: "cancel" };

function isWord(c: string): boolean {
    return /[A-Za-z0-9_]/.test(c);
}

function isSpace(c: string): boolean {
    return c === " " || c === "\t" || c === "\n";
}

function kind(c: string | undefined, big: boolean): number {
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

function nextWord(t: string, i: number, big: boolean): number {
    const k = kind(t[i], big);
    let j = i;
    if (k !== 0) while (j < t.length && kind(t[j], big) === k) j++;
    while (j < t.length && isSpace(t[j])) j++;
    return j;
}

function prevWord(t: string, i: number, big: boolean): number {
    let j = i - 1;
    while (j > 0 && isSpace(t[j])) j--;
    const k = kind(t[j], big);
    while (j > 0 && kind(t[j - 1], big) === k && k !== 0) j--;
    return Math.max(0, j);
}

function wordEnd(t: string, i: number, big: boolean): number {
    let j = i + 1;
    while (j < t.length && isSpace(t[j])) j++;
    const k = kind(t[j], big);
    while (j + 1 < t.length && kind(t[j + 1], big) === k) j++;
    return Math.min(j, Math.max(0, t.length - 1));
}

function firstNonBlank(t: string, i: number): number {
    let j = lineStart(t, i);
    const e = lineEnd(t, i);
    while (j < e && (t[j] === " " || t[j] === "\t")) j++;
    return j;
}

function vertical(t: string, i: number, delta: number): number {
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

function findChar(t: string, i: number, ch: string, forward: boolean, till: boolean): number {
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

function innerWord(t: string, c: number): [number, number] | null {
    if (c >= t.length) return null;
    if (isSpace(t[c])) {
        let j = c;
        while (j < t.length && isSpace(t[j]) && t[j] !== "\n") j++;
        if (j >= t.length || t[j] === "\n") return null;
        const k = kind(t[j], false);
        let a = j;
        while (a > 0 && kind(t[a - 1], false) === k && !isSpace(t[a - 1])) a--;
        let b = j + 1;
        while (b < t.length && kind(t[b], false) === k && !isSpace(t[b])) b++;
        return [a, b];
    }
    const k = kind(t[c], false);
    let a = c;
    let b = c + 1;
    while (a > 0 && kind(t[a - 1], false) === k && !isSpace(t[a - 1])) a--;
    while (b < t.length && kind(t[b], false) === k && !isSpace(t[b])) b++;
    return [a, b];
}

function wordObject(t: string, c: number, around: boolean): [number, number] | null {
    const r = innerWord(t, c);
    if (!r) return null;
    if (!around) return r;
    let a = r[0];
    let b = r[1];
    let j = b;
    while (j < t.length && (t[j] === " " || t[j] === "\t")) j++;
    if (j > b) return [a, j];
    let i = a;
    while (i > 0 && (t[i - 1] === " " || t[i - 1] === "\t")) i--;
    return [i, b];
}

export function reset(b: Buffer, text: string, cursor: number): void {
    b.mode = "insert";
    b.cursor = cursor;
    b.count = "";
    b.op = null;
    b.obj = null;
    b.pending = null;
    b.gPrefix = false;
    b.reg = { text: "", linewise: false };
    b.undo = [];
    b.redo = [];
    b.insertBase = { text, cursor };
}

function takeCount(b: Buffer): number {
    const n = parseInt(b.count, 10);
    b.count = "";
    return Number.isFinite(n) && n > 0 ? n : 1;
}

function snapshot(b: Buffer, text: string, cursor: number): void {
    b.undo.push({ text, cursor });
    if (b.undo.length > 200) b.undo.shift();
    b.redo = [];
}

function motion(t: string, c: number, key: string, n: number): Motion | null {
    let i = c;
    switch (key) {
        case "h":
        case "ArrowLeft":
        case "Backspace":
            return { to: Math.max(lineStart(t, c), c - n), kind: "excl" };
        case "l":
        case "ArrowRight":
            return { to: Math.min(lastChar(t, c) + 1, c + n), kind: "excl" };
        case "j":
        case "ArrowDown":
            return { to: vertical(t, c, n), kind: "line" };
        case "k":
        case "ArrowUp":
            return { to: vertical(t, c, -n), kind: "line" };
        case "w":
        case "W":
            for (let k = 0; k < n; k++) i = nextWord(t, i, key === "W");
            return { to: i, kind: "excl" };
        case "b":
        case "B":
            for (let k = 0; k < n; k++) i = prevWord(t, i, key === "B");
            return { to: i, kind: "excl" };
        case "e":
        case "E":
            for (let k = 0; k < n; k++) i = wordEnd(t, i, key === "E");
            return { to: i, kind: "incl" };
        case "0":
        case "Home":
            return { to: lineStart(t, c), kind: "excl" };
        case "^":
            return { to: firstNonBlank(t, c), kind: "excl" };
        case "$":
        case "End":
            return { to: lastChar(t, c), kind: "incl" };
        case "G":
            return { to: lineStart(t, t.length), kind: "line" };
        default:
            return null;
    }
}

function syncResult(b: Buffer, text: string): Result {
    b.cursor = clampNormal(text, b.cursor);
    return { kind: "sync", text, cursor: b.cursor, mode: b.mode };
}

function applyOperator(b: Buffer, op: Operator, t: string, c: number, mv: Motion): Result {
    let a = Math.min(c, mv.to);
    let bpos = Math.max(c, mv.to);
    const linewise = mv.kind === "line";
    if (linewise) {
        a = lineStart(t, a);
        bpos = Math.min(t.length, lineEnd(t, bpos) + 1);
    } else if (mv.kind === "incl") {
        bpos = Math.min(t.length, bpos + 1);
    }
    return operate(b, op, t, a, bpos, linewise);
}

function operate(b: Buffer, op: Operator, t: string, a: number, c: number, linewise: boolean): Result {
    const start = Math.max(0, Math.min(a, c));
    const end = Math.max(start, Math.min(c, t.length));
    b.reg = { text: t.slice(start, end), linewise };
    if (op === "y") {
        b.mode = "normal";
        b.cursor = clampNormal(t, start);
        return syncResult(b, t);
    }
    snapshot(b, t, b.cursor);
    let next = t.slice(0, start) + t.slice(end);
    let at = start;
    if (linewise && op === "c") {
        next = t.slice(0, start) + "\n" + t.slice(end);
        if (end >= t.length && start > 0) next = t.slice(0, start);
        at = start;
    } else if (linewise && start > 0 && start >= next.length) {
        next = next.replace(/\n$/, "");
        at = lineStart(next, next.length);
    }
    if (op === "c") {
        b.mode = "insert";
        b.cursor = Math.max(0, Math.min(at, next.length));
        b.insertBase = null;
    } else {
        b.mode = "normal";
        b.cursor = clampNormal(next, at);
    }
    return { kind: "sync", text: next, cursor: b.cursor, mode: b.mode };
}

function enterInsert(b: Buffer, text: string, at: number): Result {
    const pos = Math.max(0, Math.min(at, text.length));
    b.mode = "insert";
    b.cursor = pos;
    b.insertBase = { text, cursor: pos };
    b.count = "";
    b.op = null;
    b.obj = null;
    b.pending = null;
    b.gPrefix = false;
    return { kind: "sync", text, cursor: pos, mode: "insert" };
}

function linewiseRange(t: string, c: number, n: number): [number, number] {
    const a = lineStart(t, c);
    const end = vertical(t, c, n - 1);
    const b = Math.min(t.length, lineEnd(t, end) + 1);
    return [a, b];
}

function put(b: Buffer, text: string, before: boolean): Result {
    const r = b.reg;
    if (!r.text) return { kind: "none" };
    snapshot(b, text, b.cursor);
    if (r.linewise) {
        const body = r.text.endsWith("\n") ? r.text : r.text + "\n";
        if (before) {
            const at = lineStart(text, b.cursor);
            const next = text.slice(0, at) + body + text.slice(at);
            b.mode = "normal";
            b.cursor = clampNormal(next, at);
            return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
        }
        const e = lineEnd(text, b.cursor);
        const ins = e >= text.length ? "\n" + body.replace(/\n$/, "") : body;
        const at = e >= text.length ? e + 1 : e + 1;
        const cut = e >= text.length ? e : e + 1;
        const next = text.slice(0, cut) + ins + text.slice(cut);
        b.mode = "normal";
        b.cursor = clampNormal(next, Math.min(at, next.length));
        return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
    }
    const at = before || text.length === 0 ? b.cursor : Math.min(text.length, b.cursor + 1);
    const next = text.slice(0, at) + r.text + text.slice(at);
    b.mode = "normal";
    b.cursor = clampNormal(next, at + r.text.length - 1);
    return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
}

function redo(b: Buffer, text: string): Result {
    const r = b.redo.pop();
    if (!r) return { kind: "none" };
    b.undo.push({ text, cursor: b.cursor });
    b.insertBase = null;
    b.mode = "normal";
    b.cursor = clampNormal(r.text, r.cursor);
    return { kind: "sync", text: r.text, cursor: b.cursor, mode: "normal" };
}

function undo(b: Buffer, text: string): Result {
    const u = b.undo.pop();
    if (!u) return { kind: "none" };
    b.redo.push({ text, cursor: b.cursor });
    b.insertBase = null;
    b.mode = "normal";
    b.cursor = clampNormal(u.text, u.cursor);
    return { kind: "sync", text: u.text, cursor: b.cursor, mode: "normal" };
}

export function handle(b: Buffer, input: Input): Result {
    const text = input.text;
    if (b.mode === "insert") {
        if (input.key === "Mod+Enter") return { kind: "commit", text };
        if (input.key === "Escape") {
            const focus = Math.max(0, Math.min(input.selFocus, text.length));
            const cursor = clampNormal(text, Math.max(lineStart(text, focus), focus - 1));
            if (b.insertBase && b.insertBase.text !== text) {
                snapshot(b, b.insertBase.text, b.insertBase.cursor);
            }
            b.insertBase = null;
            b.mode = "normal";
            b.cursor = cursor;
            b.count = "";
            b.op = null;
            b.obj = null;
            b.pending = null;
            b.gPrefix = false;
            return { kind: "sync", text, cursor, mode: "normal" };
        }
        return { kind: "none" };
    }

    const selLo = Math.min(input.selAnchor, input.selFocus);
    if (Number.isFinite(selLo) && selLo >= 0 && selLo !== b.cursor) {
        b.cursor = clampNormal(text, Math.min(selLo, text.length));
    }
    if (b.cursor > text.length) b.cursor = clampNormal(text, text.length);

    const key = input.key;
    if (input.meta || input.alt) {
        if (key === "Enter" && input.meta) return { kind: "commit", text };
        return { kind: "none" };
    }
    if (input.ctrl) {
        if (key.toLowerCase() === "r") return redo(b, text);
        if (key === "Enter") return { kind: "commit", text };
        return { kind: "none" };
    }
    if (key === "Escape") {
        b.count = "";
        b.op = null;
        b.obj = null;
        b.pending = null;
        b.gPrefix = false;
        return { kind: "cancel" };
    }
    if (key === "Enter") return { kind: "commit", text };

    if (b.pending) {
        const p = b.pending;
        b.pending = null;
        const n = takeCount(b);
        if (key.length !== 1) return { kind: "none" };
        if (p === "r") {
            if (b.cursor < text.length && text[b.cursor] !== "\n") {
                snapshot(b, text, b.cursor);
                const count = Math.max(1, n);
                const e = Math.min(lineEnd(text, b.cursor), b.cursor + count);
                const repl = key.repeat(Math.max(0, e - b.cursor));
                const next = text.slice(0, b.cursor) + repl + text.slice(e);
                b.mode = "normal";
                b.cursor = clampNormal(next, e - 1);
                return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
            }
            return { kind: "none" };
        }
        let target = b.cursor;
        const forward = p === "f" || p === "t";
        const till = p === "t" || p === "T";
        for (let k = 0; k < n; k++) target = findChar(text, target, key, forward, till);
        if (b.op) {
            const op = b.op;
            b.op = null;
            return applyOperator(b, op, text, b.cursor, { to: target, kind: "incl" });
        }
        b.cursor = clampNormal(text, target);
        return { kind: "sync", text, cursor: b.cursor, mode: "normal" };
    }

    if (b.op && (key === "i" || key === "a")) {
        b.obj = key;
        return { kind: "none" };
    }
    if (b.op && b.obj) {
        const obj = b.obj;
        b.obj = null;
        if (key === "w" || key === "W") {
            const range = wordObject(text, b.cursor, obj === "a");
            if (range) {
                const op = b.op;
                b.op = null;
                return operate(b, op, text, range[0], range[1], false);
            }
        }
        b.op = null;
        return { kind: "none" };
    }

    if (/^[1-9]$/.test(key) || (key === "0" && b.count !== "")) {
        b.count += key;
        return { kind: "none" };
    }
    if (key === "f" || key === "F" || key === "t" || key === "T" || (key === "r" && !b.op)) {
        b.pending = key;
        return { kind: "none" };
    }
    if (key === "g") {
        if (!b.gPrefix) {
            b.gPrefix = true;
            return { kind: "none" };
        }
        b.gPrefix = false;
        takeCount(b);
        const mv: Motion = { to: 0, kind: "line" };
        if (b.op) {
            const op = b.op;
            b.op = null;
            return applyOperator(b, op, text, b.cursor, mv);
        }
        b.cursor = 0;
        return { kind: "sync", text, cursor: b.cursor, mode: "normal" };
    }
    b.gPrefix = false;

    const n = takeCount(b);
    if (b.op) {
        const op = b.op;
        if (key === op) {
            b.op = null;
            const [a, cpos] = linewiseRange(text, b.cursor, n);
            return operate(b, op, text, a, cpos, true);
        }
        const k = op === "c" && key === "w" ? "e" : op === "c" && key === "W" ? "E" : key;
        const mv = motion(text, b.cursor, k, n);
        b.op = null;
        if (!mv) return { kind: "none" };
        return applyOperator(b, op, text, b.cursor, mv);
    }

    if (key === "u") return undo(b, text);
    if (key === "i") return enterInsert(b, text, b.cursor);
    if (key === "a") {
        const c = b.cursor;
        return enterInsert(b, text, c < text.length && text[c] !== "\n" ? c + 1 : c);
    }
    if (key === "I") return enterInsert(b, text, firstNonBlank(text, b.cursor));
    if (key === "A") return enterInsert(b, text, lineEnd(text, b.cursor));

    const mv = motion(text, b.cursor, key, n);
    if (mv) {
        b.cursor = clampNormal(text, mv.to);
        return { kind: "sync", text, cursor: b.cursor, mode: "normal" };
    }

    switch (key) {
        case "o": {
            const e = lineEnd(text, b.cursor);
            snapshot(b, text, b.cursor);
            const next = text.slice(0, e) + "\n" + text.slice(e);
            const at = Math.min(next.length, e + 1);
            b.mode = "insert";
            b.cursor = at;
            b.insertBase = null;
            return { kind: "sync", text: next, cursor: at, mode: "insert" };
        }
        case "O": {
            const s = lineStart(text, b.cursor);
            snapshot(b, text, b.cursor);
            const next = text.slice(0, s) + "\n" + text.slice(s);
            b.mode = "insert";
            b.cursor = s;
            b.insertBase = null;
            return { kind: "sync", text: next, cursor: s, mode: "insert" };
        }
        case "d":
        case "c":
        case "y":
            b.op = key;
            return { kind: "none" };
        case "D":
            return applyOperator(b, "d", text, b.cursor, { to: lineEnd(text, b.cursor), kind: "excl" });
        case "C":
            return applyOperator(b, "c", text, b.cursor, { to: lineEnd(text, b.cursor), kind: "excl" });
        case "Y": {
            const [a, cpos] = linewiseRange(text, b.cursor, n);
            return operate(b, "y", text, a, cpos, true);
        }
        case "x":
        case "Delete": {
            if (b.cursor < text.length && text[b.cursor] !== "\n") {
                const end = Math.min(lineEnd(text, b.cursor), b.cursor + n);
                return operate(b, "d", text, b.cursor, end, false);
            }
            return { kind: "none" };
        }
        case "X": {
            const s = lineStart(text, b.cursor);
            if (b.cursor > s) return operate(b, "d", text, Math.max(s, b.cursor - n), b.cursor, false);
            return { kind: "none" };
        }
        case "s": {
            const end = Math.min(lineEnd(text, b.cursor), b.cursor + n);
            return operate(b, "c", text, b.cursor, end, false);
        }
        case "S": {
            const a = lineStart(text, b.cursor);
            const end = lineEnd(text, b.cursor);
            return operate(b, "c", text, a, end, false);
        }
        case "p":
            return put(b, text, false);
        case "P":
            return put(b, text, true);
        case "~": {
            if (b.cursor < text.length) {
                const ch = text[b.cursor];
                if (ch !== "\n") {
                    snapshot(b, text, b.cursor);
                    const flipped = ch === ch.toUpperCase() ? ch.toLowerCase() : ch.toUpperCase();
                    const next = text.slice(0, b.cursor) + flipped + text.slice(b.cursor + 1);
                    b.mode = "normal";
                    b.cursor = clampNormal(next, b.cursor + 1);
                    return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
                }
            }
            return { kind: "none" };
        }
        case "J": {
            const e = lineEnd(text, b.cursor);
            if (e < text.length) {
                let j = e + 1;
                while (j < text.length && (text[j] === " " || text[j] === "\t")) j++;
                snapshot(b, text, b.cursor);
                const next = text.slice(0, e) + " " + text.slice(j);
                b.mode = "normal";
                b.cursor = clampNormal(next, e);
                return { kind: "sync", text: next, cursor: b.cursor, mode: "normal" };
            }
            return { kind: "none" };
        }
        case "v":
        case "V":
            return { kind: "none" };
        default:
            return { kind: "none" };
    }
}
