fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

fn kind(c: Option<&char>, big: bool) -> u8 {
    match c {
        None => 0,
        Some(c) if is_space(*c) => 0,
        Some(c) if big || c.is_alphanumeric() || *c == '_' => 1,
        Some(_) => 2,
    }
}

pub fn line_start(t: &[char], i: usize) -> usize {
    t[..i.min(t.len())].iter().rposition(|c| *c == '\n').map_or(0, |n| n + 1)
}

pub fn line_end(t: &[char], i: usize) -> usize {
    let i = i.min(t.len());
    t[i..].iter().position(|c| *c == '\n').map_or(t.len(), |n| i + n)
}

pub fn last_char(t: &[char], i: usize) -> usize {
    line_end(t, i).saturating_sub(1).max(line_start(t, i))
}

pub fn clamp(t: &[char], i: usize) -> usize {
    let i = i.min(t.len());
    match t.get(i) {
        None => last_char(t, i),
        Some('\n') if i > line_start(t, i) => i - 1,
        Some(_) => i,
    }
}

pub fn next_word(t: &[char], i: usize, big: bool) -> usize {
    let k = kind(t.get(i), big);
    let mut j = i;
    while k != 0 && j < t.len() && kind(t.get(j), big) == k {
        j += 1;
    }
    while j < t.len() && is_space(t[j]) {
        j += 1;
    }
    j
}

pub fn prev_word(t: &[char], i: usize, big: bool) -> usize {
    let mut j = i.min(t.len()).saturating_sub(1);
    while j > 0 && is_space(t[j]) {
        j -= 1;
    }
    let k = kind(t.get(j), big);
    while k != 0 && j > 0 && kind(t.get(j - 1), big) == k {
        j -= 1;
    }
    j
}

pub fn word_end(t: &[char], i: usize, big: bool) -> usize {
    let mut j = i + 1;
    while j < t.len() && is_space(t[j]) {
        j += 1;
    }
    let k = kind(t.get(j), big);
    while j + 1 < t.len() && kind(t.get(j + 1), big) == k {
        j += 1;
    }
    j.min(t.len().saturating_sub(1))
}

pub fn first_non_blank(t: &[char], i: usize) -> usize {
    let (start, end) = (line_start(t, i), line_end(t, i));
    start + t[start..end].iter().take_while(|c| matches!(c, ' ' | '\t')).count()
}

pub fn vertical(t: &[char], i: usize, delta: isize) -> usize {
    let mut start = line_start(t, i);
    let col = i - start;
    for _ in 0..delta.unsigned_abs() {
        if delta > 0 {
            let end = line_end(t, start);
            if end >= t.len() {
                break;
            }
            start = end + 1;
        } else {
            if start == 0 {
                break;
            }
            start = line_start(t, start - 1);
        }
    }
    (start + col).min(last_char(t, start))
}

pub fn find_char(t: &[char], i: usize, c: char, n: usize, forward: bool, till: bool) -> Option<usize> {
    let n = n.max(1) - 1;
    if forward {
        let from = (i + 1).min(t.len());
        let end = line_end(t, i).max(from);
        let at = (from..end).filter(|j| t[*j] == c).nth(n)?;
        Some(if till { at - 1 } else { at })
    } else {
        let at = (line_start(t, i)..i.min(t.len())).rev().filter(|j| t[*j] == c).nth(n)?;
        Some(if till { at + 1 } else { at })
    }
}

pub fn inner_word(t: &[char], c: usize, around: bool) -> Option<(usize, usize)> {
    let mut at = c;
    while matches!(t.get(at), Some(' ' | '\t')) {
        at += 1;
    }
    let k = kind(t.get(at), false);
    if k == 0 {
        return None;
    }
    let mut a = at;
    while a > 0 && kind(t.get(a - 1), false) == k {
        a -= 1;
    }
    let mut b = at + 1;
    while kind(t.get(b), false) == k {
        b += 1;
    }
    if !around {
        return Some((a, b));
    }
    let blank = |c: Option<&char>| matches!(c, Some(' ' | '\t'));
    let word_end = b;
    while blank(t.get(b)) {
        b += 1;
    }
    while b == word_end && a > 0 && blank(t.get(a - 1)) {
        a -= 1;
    }
    Some((a, b))
}
