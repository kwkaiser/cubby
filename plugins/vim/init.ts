import plugin from "@opencode/plugin";
import * as m from "./motions";

type Mode = "insert" | "normal" | "visual" | "vline";
type Operator = "d" | "c" | "y";
type Pending = "f" | "F" | "t" | "T" | "r";
type Motion = { to: number; kind: "excl" | "incl" | "line" };
type Edit = { text: string; cursor: number };
type Options = { showInsert?: boolean; startInNormal?: boolean };
type State = {
    mode: Mode;
    cursor: number;
    vstart: number;
    count: string;
    op: Operator | null;
    pending: Pending | null;
    gPrefix: boolean;
    reg: { text: string; linewise: boolean };
    undo: Edit[];
    redo: Edit[];
};

export default plugin.defineWindow<Options>((ctx) => {
    const Composer = ctx.GetService("Composer");
    const options = ctx.options || {};

    const st: State = {
        mode: "insert",
        cursor: 0,
        vstart: 0,
        count: "",
        op: null,
        pending: null,
        gPrefix: false,
        reg: { text: "", linewise: false },
        undo: [],
        redo: [],
    };

    function label(mode: Mode): string | null {
        if (mode === "normal") return "NORMAL";
        if (mode === "visual") return "VISUAL";
        if (mode === "vline") return "V-LINE";
        return options.showInsert ? "INSERT" : null;
    }

    function setMode(mode: Mode) {
        st.mode = mode;
        Composer.SetMode(label(mode));
    }

    function inserting(): boolean {
        return st.mode === "insert";
    }

    function text() {
        return Composer.Text();
    }

    function show() {
        const t = text();
        if (st.mode === "insert") {
            Composer.SetSelection(st.cursor, st.cursor);
            return;
        }
        if (st.mode === "visual" || st.mode === "vline") {
            const [a, b] = visualRange(t);
            Composer.SetSelection(a, b);
            return;
        }
        const end = st.cursor < t.length && t[st.cursor] !== "\n" ? st.cursor + 1 : st.cursor;
        Composer.SetSelection(st.cursor, end);
    }

    function sync() {
        const t = text();
        const sel = Composer.Selection();
        const lo = Math.min(sel.anchor, sel.focus);
        const hi = Math.max(sel.anchor, sel.focus);
        const expectEnd = st.cursor < t.length && t[st.cursor] !== "\n" ? st.cursor + 1 : st.cursor;
        if (st.mode === "normal" && !(lo === st.cursor && (hi === expectEnd || hi === st.cursor))) {
            st.cursor = m.clampNormal(t, lo);
        }
        if (st.cursor > t.length) st.cursor = m.clampNormal(t, t.length);
    }

    function snapshot() {
        st.undo.push({ text: text(), cursor: st.cursor });
        if (st.undo.length > 200) st.undo.shift();
        st.redo = [];
    }

    function write(next: string, cursor: number) {
        snapshot();
        Composer.SetText(next);
        st.cursor = cursor;
    }

    function visualRange(t: string): [number, number] {
        let a = Math.min(st.vstart, st.cursor);
        let b = Math.max(st.vstart, st.cursor) + 1;
        if (st.mode === "vline") {
            a = m.lineStart(t, a);
            b = Math.min(t.length, m.lineEnd(t, b - 1) + 1);
        }
        return [a, Math.min(b, t.length)];
    }

    function count() {
        const n = parseInt(st.count, 10);
        st.count = "";
        return Number.isFinite(n) && n > 0 ? n : 1;
    }

    function enterInsert(at: number) {
        snapshot();
        st.cursor = at;
        setMode("insert");
        show();
    }

    function motion(t: string, c: number, key: string, n: number): Motion | null {
        let i = c;
        switch (key) {
            case "h":
            case "ArrowLeft":
                return { to: Math.max(m.lineStart(t, c), c - n), kind: "excl" };
            case "l":
            case "ArrowRight":
                return { to: Math.min(m.lastChar(t, c) + 1, c + n), kind: "excl" };
            case "j":
            case "ArrowDown":
                return { to: m.vertical(t, c, n), kind: "line" };
            case "k":
            case "ArrowUp":
                return { to: m.vertical(t, c, -n), kind: "line" };
            case "w":
            case "W":
                for (let k = 0; k < n; k++) i = m.nextWord(t, i, key === "W");
                return { to: i, kind: "excl" };
            case "b":
            case "B":
                for (let k = 0; k < n; k++) i = m.prevWord(t, i, key === "B");
                return { to: i, kind: "excl" };
            case "e":
            case "E":
                for (let k = 0; k < n; k++) i = m.wordEnd(t, i, key === "E");
                return { to: i, kind: "incl" };
            case "0":
            case "Home":
                return { to: m.lineStart(t, c), kind: "excl" };
            case "^":
                return { to: m.firstNonBlank(t, c), kind: "excl" };
            case "$":
            case "End":
                return { to: m.lastChar(t, c), kind: "incl" };
            case "G":
                return { to: m.lineStart(t, t.length), kind: "line" };
            default:
                return null;
        }
    }

    function applyOperator(op: Operator, t: string, c: number, mv: Motion) {
        let a = Math.min(c, mv.to);
        let b = Math.max(c, mv.to);
        let linewise = mv.kind === "line";
        if (linewise) {
            a = m.lineStart(t, a);
            b = Math.min(t.length, m.lineEnd(t, b) + 1);
        } else if (mv.kind === "incl") {
            b = Math.min(t.length, b + 1);
        }
        operate(op, t, a, b, linewise);
    }

    function operate(op: Operator, t: string, a: number, b: number, linewise: boolean) {
        st.reg = { text: t.slice(a, b), linewise };
        if (op === "y") {
            st.cursor = m.clampNormal(t, a);
            return;
        }
        let next = t.slice(0, a) + t.slice(b);
        let at = a;
        if (linewise && op === "c") {
            next = t.slice(0, a) + "\n" + t.slice(b);
            if (b >= t.length && a > 0) next = t.slice(0, a);
            at = a;
        } else if (linewise && a > 0 && a >= next.length) {
            next = next.replace(/\n$/, "");
            at = m.lineStart(next, next.length);
        }
        write(next, op === "c" ? at : m.clampNormal(next, at));
        if (op === "c") {
            setMode("insert");
        }
    }

    function put(before: boolean) {
        const t = text();
        const r = st.reg;
        if (!r.text) return;
        if (r.linewise) {
            const body = r.text.endsWith("\n") ? r.text : r.text + "\n";
            if (before) {
                const at = m.lineStart(t, st.cursor);
                write(t.slice(0, at) + body + t.slice(at), at);
            } else {
                const e = m.lineEnd(t, st.cursor);
                const ins = e >= t.length ? "\n" + body.replace(/\n$/, "") : body;
                const at = e >= t.length ? e + 1 : e + 1;
                write(t.slice(0, e >= t.length ? e : e + 1) + ins + t.slice(e >= t.length ? e : e + 1), Math.min(at, t.length + ins.length));
            }
            return;
        }
        const at = before || t.length === 0 ? st.cursor : st.cursor + 1;
        const next = t.slice(0, at) + r.text + t.slice(at);
        write(next, at + r.text.length - 1);
    }

    function normal(ev: ComposerKeyEvent): boolean {
        const t = text();
        const key = ev.key;
        if (ev.ctrl && key === "r") {
            const r = st.redo.pop();
            if (r) {
                st.undo.push({ text: t, cursor: st.cursor });
                Composer.SetText(r.text);
                st.cursor = r.cursor;
            }
            return true;
        }
        if (ev.meta || ev.ctrl) return false;
        if (st.pending) {
            const p = st.pending;
            st.pending = null;
            if (key.length !== 1) return true;
            if (p === "r") {
                if (st.cursor < t.length && t[st.cursor] !== "\n") write(t.slice(0, st.cursor) + key + t.slice(st.cursor + 1), st.cursor);
                return true;
            }
            const target = m.findChar(t, st.cursor, key, p === "f" || p === "t", p === "t" || p === "T");
            if (st.op) {
                const op = st.op;
                st.op = null;
                applyOperator(op, t, st.cursor, { to: target, kind: "incl" });
            } else {
                st.cursor = target;
            }
            return true;
        }
        if (/^[1-9]$/.test(key) || (key === "0" && st.count !== "")) {
            st.count += key;
            return true;
        }
        if (key === "f" || key === "F" || key === "t" || key === "T" || (key === "r" && !st.op)) {
            st.pending = key;
            return true;
        }
        if (key === "g") {
            st.gPrefix = !st.gPrefix;
            if (!st.gPrefix) {
                const mv: Motion = { to: 0, kind: "line" };
                if (st.op) {
                    const op = st.op;
                    st.op = null;
                    applyOperator(op, t, st.cursor, mv);
                } else {
                    st.cursor = 0;
                }
            }
            return true;
        }
        st.gPrefix = false;
        const n = count();
        if (st.op) {
            const op = st.op;
            if (key === op) {
                st.op = null;
                const a = m.lineStart(t, st.cursor);
                const end = m.vertical(t, st.cursor, n - 1);
                const b = Math.min(t.length, m.lineEnd(t, end) + 1);
                operate(op, t, a, b, true);
                return true;
            }
            st.op = null;
            const k = op === "c" && key === "w" ? "e" : op === "c" && key === "W" ? "E" : key;
            const mv = motion(t, st.cursor, k, n);
            if (mv) applyOperator(op, t, st.cursor, mv);
            return true;
        }
        const mv = motion(t, st.cursor, key, n);
        if (mv) {
            st.cursor = m.clampNormal(t, mv.to);
            return true;
        }
        switch (key) {
            case "Escape":
                st.count = "";
                return true;
            case "Enter":
                Composer.Send();
                return true;
            case "i":
                enterInsert(st.cursor);
                return true;
            case "a":
                enterInsert(Math.min(t.length, t[st.cursor] === "\n" || st.cursor >= t.length ? st.cursor : st.cursor + 1));
                return true;
            case "I":
                enterInsert(m.firstNonBlank(t, st.cursor));
                return true;
            case "A":
                enterInsert(m.lineEnd(t, st.cursor));
                return true;
            case "o": {
                const e = m.lineEnd(t, st.cursor);
                write(t.slice(0, e) + "\n" + t.slice(e), e + 1);
                setMode("insert");
                return true;
            }
            case "O": {
                const s = m.lineStart(t, st.cursor);
                write(t.slice(0, s) + "\n" + t.slice(s), s);
                setMode("insert");
                return true;
            }
            case "d":
            case "c":
            case "y":
                st.op = key;
                return true;
            case "D":
                applyOperator("d", t, st.cursor, { to: m.lineEnd(t, st.cursor), kind: "excl" });
                return true;
            case "C":
                applyOperator("c", t, st.cursor, { to: m.lineEnd(t, st.cursor), kind: "excl" });
                return true;
            case "Y":
                operate("y", t, m.lineStart(t, st.cursor), Math.min(t.length, m.lineEnd(t, st.cursor) + 1), true);
                return true;
            case "x":
            case "Delete":
                if (st.cursor < t.length && t[st.cursor] !== "\n") operate("d", t, st.cursor, Math.min(m.lineEnd(t, st.cursor), st.cursor + n), false);
                return true;
            case "X":
                if (st.cursor > m.lineStart(t, st.cursor)) operate("d", t, Math.max(m.lineStart(t, st.cursor), st.cursor - n), st.cursor, false);
                return true;
            case "s":
                operate("c", t, st.cursor, Math.min(m.lineEnd(t, st.cursor), st.cursor + n), false);
                return true;
            case "S":
                operate("c", t, m.lineStart(t, st.cursor), m.lineEnd(t, st.cursor), false);
                return true;
            case "p":
                put(false);
                return true;
            case "P":
                put(true);
                return true;
            case "u": {
                const u = st.undo.pop();
                if (u) {
                    st.redo.push({ text: t, cursor: st.cursor });
                    Composer.SetText(u.text);
                    st.cursor = m.clampNormal(u.text, u.cursor);
                }
                return true;
            }
            case "~":
                if (st.cursor < t.length) {
                    const c = t[st.cursor];
                    const flipped = c === c.toUpperCase() ? c.toLowerCase() : c.toUpperCase();
                    write(t.slice(0, st.cursor) + flipped + t.slice(st.cursor + 1), m.clampNormal(t, st.cursor + 1));
                }
                return true;
            case "J": {
                const e = m.lineEnd(t, st.cursor);
                if (e < t.length) {
                    let j = e + 1;
                    while (j < t.length && (t[j] === " " || t[j] === "\t")) j++;
                    write(t.slice(0, e) + " " + t.slice(j), e);
                }
                return true;
            }
            case "v":
                st.vstart = st.cursor;
                setMode("visual");
                return true;
            case "V":
                st.vstart = st.cursor;
                setMode("vline");
                return true;
            default:
                return key.length === 1 || key === "Backspace" || key === "Tab";
        }
    }

    function visual(ev: ComposerKeyEvent): boolean {
        const t = text();
        const key = ev.key;
        if (ev.meta || ev.ctrl) return false;
        if (key === "Escape" || key === "v" || key === "V") {
            if ((key === "v" && st.mode === "vline") || (key === "V" && st.mode === "visual")) {
                setMode(key === "v" ? "visual" : "vline");
                return true;
            }
            setMode("normal");
            return true;
        }
        if (/^[1-9]$/.test(key) || (key === "0" && st.count !== "")) {
            st.count += key;
            return true;
        }
        const n = count();
        const mv = motion(t, st.cursor, key, n);
        if (mv) {
            st.cursor = m.clampNormal(t, mv.to);
            return true;
        }
        if (key === "d" || key === "x" || key === "c" || key === "y" || key === "s") {
            const [a, b] = visualRange(t);
            const op = key === "x" ? "d" : key === "s" ? "c" : key;
            const linewise = st.mode === "vline";
            setMode("normal");
            operate(op, t, a, b, linewise);
            if (op === "c") setMode("insert");
            return true;
        }
        return key.length === 1;
    }

    Composer.OnKey((ev) => {
        if (st.mode === "insert") {
            if (ev.key === "Escape" || (ev.ctrl && ev.key === "[")) {
                const t = text();
                const c = Composer.Selection().focus;
                st.cursor = m.clampNormal(t, Math.max(m.lineStart(t, c), c - 1));
                setMode("normal");
                show();
                return true;
            }
            return false;
        }
        sync();
        const handled = st.mode === "normal" ? normal(ev) : visual(ev);
        if (!inserting() || handled) show();
        return handled;
    });

    setMode(options.startInNormal ? "normal" : "insert");
});
