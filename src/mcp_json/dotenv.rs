use std::collections::BTreeMap;

pub type Env = BTreeMap<String, String>;

pub fn parse_dotenv(text: &str, env: &mut Env) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let raw = lines[index];
        index += 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
            continue;
        }
        let mut value = value.trim_start();
        let parsed = if let Some(rest) = value.strip_prefix('\'') {
            let mut body = String::new();
            let mut rest = rest;
            loop {
                if let Some(end) = rest.find('\'') {
                    body.push_str(&rest[..end]);
                    break;
                }
                body.push_str(rest);
                if index >= lines.len() {
                    break;
                }
                body.push('\n');
                rest = lines[index];
                index += 1;
            }
            body
        } else if let Some(mut rest) = value.strip_prefix('"') {
            let mut body = String::new();
            loop {
                let mut chars = rest.chars().peekable();
                let mut closed = false;
                while let Some(ch) = chars.next() {
                    if ch == '\\' {
                        match chars.next() {
                            Some('n') => body.push('\n'),
                            Some('r') => body.push('\r'),
                            Some('t') => body.push('\t'),
                            Some('\\') => body.push('\\'),
                            Some('"') => body.push('"'),
                            Some('$') => {
                                body.push('\\');
                                body.push('$');
                            }
                            Some(other) => body.push(other),
                            None => body.push('\\'),
                        }
                    } else if ch == '"' {
                        closed = true;
                        break;
                    } else {
                        body.push(ch);
                    }
                }
                if closed || index >= lines.len() {
                    break;
                }
                body.push('\n');
                rest = lines[index];
                index += 1;
            }
            expand_vars(&body, env, true)
        } else {
            value = value.trim();
            let mut cut = value.len();
            for (i, ch) in value.char_indices() {
                if ch == '#' && (i == 0 || value[..i].ends_with(|c: char| c.is_whitespace())) {
                    cut = i;
                    break;
                }
            }
            let body = value[..cut].trim_end();
            expand_vars(body, env, true)
        };
        env.insert(key.to_owned(), parsed.clone());
        out.push((key.to_owned(), parsed));
    }
    out
}

pub fn expand(input: &str, env: &Env) -> String {
    expand_vars(input, env, false)
}

fn expand_vars(input: &str, env: &Env, bare: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'$' {
            out.push('$');
            i += 2;
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(end) = closing_brace(input, i + 2) {
                    let inner = &input[i + 2..end];
                    if let Some(value) = eval_braced(inner, env) {
                        out.push_str(&value);
                        i = end + 1;
                        continue;
                    }
                }
            } else if bare && i + 1 < bytes.len() && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                let mut end = i + 2;
                while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                    end += 1;
                }
                let name = &input[i + 1..end];
                if let Some(value) = env.get(name) {
                    out.push_str(value);
                }
                i = end;
                continue;
            }
        }
        let ch = input[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn closing_brace(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut depth = 1usize;
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn eval_braced(inner: &str, env: &Env) -> Option<String> {
    if let Some((name, default)) = inner.split_once(":-") {
        if !valid_name(name) {
            return None;
        }
        return Some(match env.get(name) {
            Some(value) if !value.is_empty() => value.clone(),
            _ => expand(default, env),
        });
    }
    if let Some((name, default)) = inner.split_once('-') {
        if !valid_name(name) {
            return None;
        }
        return Some(match env.get(name) {
            Some(value) => value.clone(),
            None => expand(default, env),
        });
    }
    if !valid_name(inner) {
        return None;
    }
    Some(env.get(inner).cloned().unwrap_or_default())
}
