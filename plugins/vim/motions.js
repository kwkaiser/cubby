function isWord(c) {
    return /[A-Za-z0-9_]/.test(c);
}

function isSpace(c) {
    return c === " " || c === "\t" || c === "\n";
}

function kind(c, big) {
    if (c === undefined || isSpace(c)) return 0;
    if (big) return 1;
    return isWord(c) ? 1 : 2;
}

function lineStart(t, i) {
    const n = t.lastIndexOf("\n", i - 1);
    return n < 0 ? 0 : n + 1;
}

function lineEnd(t, i) {
    const n = t.indexOf("\n", i);
    return n < 0 ? t.length : n;
}

function lastChar(t, i) {
    const s = lineStart(t, i);
    const e = lineEnd(t, i);
    return e > s ? e - 1 : s;
}

function clampNormal(t, i) {
    if (i <= 0) return 0;
    if (i >= t.length) return Math.max(0, lastChar(t, t.length));
    if (t[i] === "\n" && i > lineStart(t, i)) return i - 1;
    return i;
}

function nextWord(t, i, big) {
    const k = kind(t[i], big);
    let j = i;
    if (k !== 0) while (j < t.length && kind(t[j], big) === k) j++;
    while (j < t.length && isSpace(t[j])) j++;
    return j;
}

function prevWord(t, i, big) {
    let j = i - 1;
    while (j > 0 && isSpace(t[j])) j--;
    const k = kind(t[j], big);
    while (j > 0 && kind(t[j - 1], big) === k && k !== 0) j--;
    return Math.max(0, j);
}

function wordEnd(t, i, big) {
    let j = i + 1;
    while (j < t.length && isSpace(t[j])) j++;
    const k = kind(t[j], big);
    while (j + 1 < t.length && kind(t[j + 1], big) === k) j++;
    return Math.min(j, Math.max(0, t.length - 1));
}

function firstNonBlank(t, i) {
    let j = lineStart(t, i);
    const e = lineEnd(t, i);
    while (j < e && (t[j] === " " || t[j] === "\t")) j++;
    return j;
}

function vertical(t, i, delta) {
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

function findChar(t, i, ch, forward, till) {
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

module.exports = { lineStart, lineEnd, lastChar, clampNormal, nextWord, prevWord, wordEnd, firstNonBlank, vertical, findChar };
