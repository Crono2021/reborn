//! The part of JMTE 7 (the template engine tinyMediaManager 3.1.18 renders
//! its renamer patterns with) that the renamer needs, with the same output.
//!
//! Supported, as in `com.floreysoft.jmte`:
//! * `${expr}`, `${prefix,expr,suffix}`, `${expr(default)}` and
//!   `${expr;renderer(params)}` ([`StringToken`] semantics: empty values
//!   print nothing, prefix/suffix only around non-empty values);
//! * `${if expr}`, `${if !expr}`, `${if expr = 'x'}` / `"x"` / bare operand,
//!   `${else}`, `${end}` (also nested);
//! * plain text with `\` escapes, `${-- comment}`.
//!
//! Values come from a [`Model`] that plays the role of tmm's
//! `TmmModelAdaptor` subclasses (it also cleans strings). Lists print like
//! Java's `List.toString()` (`[a, b]`), numbers through tmm's
//! `ZeroNumberRenderer` (0 prints nothing). Named renderers are the ones the
//! renamers register: `number`, `filesize`, `array`, `upper`, `lower`,
//! `title`, `first`, `date`.

/// A value as JMTE sees it after the model adaptor.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    /// A Java `String` (the model adaptor has already cleaned it).
    Str(String),
    /// A Java `Number` (`int`/`long`).
    Int(i64),
    /// A `List<String>`.
    List(Vec<String>),
    /// A date as `yyyy-MM-dd` (only used through the `date` renderer).
    Date(String),
}

impl Value {
    /// `value.toString()` in Java; `None` for `null`.
    fn java_string(&self) -> Option<String> {
        match self {
            Value::Null => None,
            Value::Str(s) | Value::Date(s) => Some(s.clone()),
            Value::Int(i) => Some(i.to_string()),
            Value::List(v) => Some(format!("[{}]", v.join(", "))),
        }
    }
}

/// Resolves expressions such as `movie.title`.
pub trait Model {
    /// `token_text` is the whole text of the token (tmm checks whether it
    /// contains `parent` to keep path separators).
    fn value(&self, expression: &str, token_text: &str) -> Value;
}

#[derive(Debug, Clone)]
enum Token {
    Text(String),
    Str {
        text: String,
        var: String,
        default: Option<String>,
        prefix: Option<String>,
        suffix: Option<String>,
        renderer: Option<String>,
        params: Option<String>,
    },
    If {
        text: String,
        expr: String,
        negated: bool,
        /// `None` = plain `if`; `Some(None)` = compare with the literal
        /// `true`; `Some(Some(op))` = compare with `op`.
        cmp: Option<Option<Operand>>,
    },
    Else,
    End,
    /// Unsupported or malformed expression: prints nothing (JMTE reports an
    /// error and appends "").
    Invalid,
}

#[derive(Debug, Clone)]
enum Operand {
    Plain(String),
    Expr(Box<Token>),
}

/// Renders `template` against `model`.
pub fn render(template: &str, model: &dyn Model) -> String {
    let tokens = tokenize(template);
    let mut out = String::new();
    let mut i = 0;
    while i < tokens.len() {
        i = content(&tokens, i, false, model, &mut out);
    }
    out
}

/// Processes the token at `i`; returns the index of the next one.
fn content(tokens: &[Token], i: usize, skip: bool, model: &dyn Model, out: &mut String) -> usize {
    match &tokens[i] {
        Token::Text(t) => {
            if !skip {
                out.push_str(t);
            }
            i + 1
        }
        t @ Token::Str { .. } => {
            if !skip {
                out.push_str(&eval_string(t, model));
            }
            i + 1
        }
        Token::If { .. } => condition(tokens, i, skip, model, out),
        Token::Else | Token::End | Token::Invalid => i + 1,
    }
}

fn condition(
    tokens: &[Token],
    start: usize,
    inherited_skip: bool,
    model: &dyn Model,
    out: &mut String,
) -> usize {
    let mut local_skip = inherited_skip || !eval_if(&tokens[start], model);
    let mut i = start + 1;
    while i < tokens.len() && !matches!(tokens[i], Token::End | Token::Else) {
        i = content(tokens, i, local_skip, model, out);
    }
    if i < tokens.len() && matches!(tokens[i], Token::Else) {
        i += 1;
        if !inherited_skip {
            local_skip = !local_skip;
        }
        while i < tokens.len() && !matches!(tokens[i], Token::End) {
            i = content(tokens, i, local_skip, model, out);
        }
    }
    // consume the `end` (a missing one simply ends the template)
    if i < tokens.len() { i + 1 } else { i }
}

fn eval_if(token: &Token, model: &dyn Model) -> bool {
    let Token::If {
        text,
        expr,
        negated,
        cmp,
    } = token
    else {
        return false;
    };
    let value = model.value(expr, text);
    let condition = match cmp {
        None => match &value {
            Value::Null => false,
            Value::List(v) => !v.is_empty(),
            other => {
                let s = other.java_string().unwrap_or_default();
                !(s.is_empty() || s.eq_ignore_ascii_case("false"))
            }
        },
        Some(op) => {
            let operand = match op {
                None => "true".to_string(),
                Some(Operand::Plain(p)) => p.clone(),
                Some(Operand::Expr(t)) => eval_string(t, model),
            };
            match value.java_string() {
                Some(v) => v == operand,
                None => false,
            }
        }
    };
    condition != *negated
}

fn eval_string(token: &Token, model: &dyn Model) -> String {
    let Token::Str {
        text,
        var,
        default,
        prefix,
        suffix,
        renderer,
        params,
    } = token
    else {
        return String::new();
    };
    let mut value = if var.is_empty() {
        Value::Null
    } else {
        model.value(var, text)
    };
    // resolveDefault
    if let Some(d) = default
        && value.java_string().is_none_or(|s| s.is_empty())
    {
        value = Value::Str(d.clone());
    }
    let named = renderer
        .as_deref()
        .filter(|r| !r.is_empty())
        .and_then(|r| named_renderer(r));
    let rendered = match (named, &value) {
        (_, Value::Null) => None,
        (Some(r), v) => Some(r(v, params.as_deref())),
        (None, Value::Int(i)) => Some(if *i != 0 {
            i.to_string()
        } else {
            String::new()
        }),
        (None, v) => v.java_string(),
    };
    match rendered {
        Some(r) if !r.is_empty() => format!(
            "{}{}{}",
            prefix.as_deref().unwrap_or(""),
            r,
            suffix.as_deref().unwrap_or("")
        ),
        _ => String::new(),
    }
}

type Renderer = fn(&Value, Option<&str>) -> String;

fn named_renderer(name: &str) -> Option<Renderer> {
    Some(match name {
        "number" => render_number,
        "filesize" => render_filesize,
        "array" => render_array,
        "upper" => |v, _| {
            v.java_string()
                .map(|s| s.to_uppercase())
                .unwrap_or_default()
        },
        "lower" => |v, _| {
            v.java_string()
                .map(|s| s.to_lowercase())
                .unwrap_or_default()
        },
        "title" => render_title_case,
        "first" => render_first,
        "date" => render_date,
        _ => return None,
    })
}

/// `NamedNumberRenderer`: `String.format(params, value)`; only integers.
fn render_number(v: &Value, params: Option<&str>) -> String {
    let Value::Int(n) = v else {
        return String::new();
    };
    java_format_int(params.unwrap_or(""), *n).unwrap_or_default()
}

/// The `%d` / `%0Nd` / `%Nd` conversions of `java.util.Formatter` (the only
/// ones tmm's tokens use), with literal text around them.
fn java_format_int(fmt: &str, n: i64) -> Option<String> {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    let mut used = false;
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'%') {
            chars.next();
            out.push('%');
            continue;
        }
        let mut zero = false;
        let mut width = String::new();
        while let Some(&d) = chars.peek() {
            if d == '0' && width.is_empty() && !zero {
                zero = true;
                chars.next();
            } else if d.is_ascii_digit() {
                width.push(d);
                chars.next();
            } else {
                break;
            }
        }
        if chars.next() != Some('d') || used {
            return None; // IllegalFormatException / missing argument
        }
        used = true;
        let w: usize = width.parse().unwrap_or(0);
        let digits = n.unsigned_abs().to_string();
        let sign = if n < 0 { "-" } else { "" };
        let len = sign.len() + digits.len();
        if len >= w {
            out.push_str(sign);
            out.push_str(&digits);
        } else if zero {
            out.push_str(sign);
            out.push_str(&"0".repeat(w - len));
            out.push_str(&digits);
        } else {
            out.push_str(&" ".repeat(w - len));
            out.push_str(sign);
            out.push_str(&digits);
        }
    }
    Some(out)
}

/// `NamedFilesizeRenderer`: gigabytes (10^9) with two decimals, formatted
/// like `String.format("%.2f G", float)` with the locale tmm runs with.
/// Palantir's `tmm.json` sets `language: es`, so the decimal separator is a
/// comma (`4,12 G`).
fn render_filesize(v: &Value, _params: Option<&str>) -> String {
    let bytes = match v {
        Value::Int(n) => *n,
        _ => 0,
    };
    // `longValue() / (1000 * 1000 * 1000f)` is float arithmetic in Java.
    let gb = (bytes as f32) / 1_000_000_000f32;
    format!("{} G", java_format_fixed2(gb as f64).replace('.', ","))
}

/// `%.2f` as `java.util.Formatter` does it: take the shortest decimal
/// representation of the double and round it HALF_UP to two decimals.
pub(crate) fn java_format_fixed2(x: f64) -> String {
    let negative = x.is_sign_negative() && x != 0.0;
    let s = format!("{}", x.abs()); // shortest round-trip, like Double.toString
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (s.clone(), String::new()),
    };
    let mut digits: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
    let int_len = digits.len();
    let frac: Vec<u8> = frac_part.bytes().map(|b| b - b'0').collect();
    for i in 0..2 {
        digits.push(*frac.get(i).unwrap_or(&0));
    }
    if frac.get(2).is_some_and(|d| *d >= 5) {
        // carry
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let split = digits.len() - 2;
    let _ = int_len;
    let int_s: String = digits[..split].iter().map(|d| (b'0' + d) as char).collect();
    let frac_s: String = digits[split..].iter().map(|d| (b'0' + d) as char).collect();
    format!("{}{}.{}", if negative { "-" } else { "" }, int_s, frac_s)
}

/// `NamedArrayRenderer`: joins a list with the parameter (default `", "`).
fn render_array(v: &Value, params: Option<&str>) -> String {
    match v {
        Value::List(items) => items.join(params.unwrap_or(", ")),
        Value::Str(s) => s.clone(),
        _ => String::new(),
    }
}

/// `NamedTitleCaseRenderer`: `WordUtils.capitalizeFully`.
fn render_title_case(v: &Value, _params: Option<&str>) -> String {
    match v {
        Value::Str(s) => capitalize_fully(s),
        _ => String::new(),
    }
}

pub(crate) fn capitalize_fully(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if c.is_whitespace() {
            start = true;
            out.push(c);
        } else if start {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// The renamers' `first` renderer: first letter upper-cased, `#` for
/// anything else.
fn render_first(v: &Value, _params: Option<&str>) -> String {
    match v {
        Value::Str(s) if !s.trim().is_empty() => {
            let first = s.trim().chars().next().unwrap_or('#');
            if first.is_alphabetic() {
                first.to_uppercase().collect()
            } else {
                "#".into()
            }
        }
        Value::Int(_) | Value::Date(_) => "#".into(),
        _ => String::new(),
    }
}

/// `NamedDateRenderer` for the `yyyy-MM-dd` / `yyyy` / `MM` / `dd` patterns.
fn render_date(v: &Value, params: Option<&str>) -> String {
    let Value::Date(d) = v else {
        return String::new();
    };
    let mut parts = d.splitn(3, '-');
    let (y, m, day) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    params
        .unwrap_or("dd.MM.yyyy")
        .replace("yyyy", y)
        .replace("MM", m)
        .replace("dd", day)
}

// ---------------------------------------------------------------- lexing --

fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut offset = 0;
    let mut from = 0;
    while let Some(start) = next_unescaped(&chars, &['$', '{'], from) {
        let expr_start = start + 2;
        let Some(end) = next_unescaped(&chars, &['}'], expr_start) else {
            break;
        };
        if start > offset {
            tokens.push(Token::Text(unescape(&chars[offset..start])));
        }
        let inner: String = chars[expr_start..end].iter().collect();
        if let Some(t) = lex(&inner) {
            tokens.push(t);
        }
        offset = end + 1;
        from = offset;
    }
    if offset < chars.len() {
        tokens.push(Token::Text(unescape(&chars[offset..])));
    }
    tokens
}

fn is_escaped(chars: &[char], index: usize) -> bool {
    index >= 1 && chars[index - 1] == '\\' && (index < 2 || chars[index - 2] != '\\')
}

fn next_unescaped(chars: &[char], pat: &[char], mut from: usize) -> Option<usize> {
    loop {
        let idx = (from..chars.len().checked_sub(pat.len() - 1)?)
            .find(|&i| chars[i..i + pat.len()] == *pat)?;
        if !is_escaped(chars, idx) {
            return Some(idx);
        }
        from = idx + pat.len();
    }
}

/// `NO_QUOTE_MINI_PARSER.unescape`: a backslash escapes the next character.
fn unescape(chars: &[char]) -> String {
    let mut out = String::new();
    let mut escaped = false;
    for &c in chars {
        if c == '\\' && !escaped {
            escaped = true;
            continue;
        }
        out.push(c);
        escaped = false;
    }
    out
}

/// `Lexer.innerNextToken`.
fn lex(untrimmed: &str) -> Option<Token> {
    if untrimmed.starts_with("--") {
        return None; // comment
    }
    let input = untrimmed.trim_start();
    let split: Vec<&str> = input.split_whitespace().collect();
    if split.is_empty() {
        return Some(empty_string_token());
    }
    if split.len() >= 2 && split[0].eq_ignore_ascii_case("if") {
        let object = split[1];
        let (negated, if_expr) = match object.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, object),
        };
        if !input.contains('=') && !input.contains(';') {
            return Some(Token::If {
                text: untrimmed.to_string(),
                expr: if_expr.to_string(),
                negated,
                cmp: None,
            });
        }
        let pos = input.find(if_expr).unwrap_or(0) + if_expr.len();
        let complete = format!("{if_expr}{}", &input[pos..]);
        let pos_eq = find_eq_outside_parens(&complete);
        let pos_semi = complete.find(';');
        let (var, operand) = match pos_eq {
            Some(p) => (
                complete[..p].trim().to_string(),
                Some(if_cmp_operand(&complete[p + 1..])),
            ),
            None => (complete.clone(), None),
        };
        // `var;renderer = x` (IfCmpRendererToken) is not used by tmm's
        // patterns; the renderer part is ignored.
        let var = match (pos_semi, pos_eq) {
            (Some(s), Some(e)) if s < e => complete[..s].to_string(),
            (Some(s), None) => complete[..s].to_string(),
            _ => var,
        };
        return Some(Token::If {
            text: untrimmed.to_string(),
            expr: var,
            negated,
            cmp: operand,
        });
    }
    if split.len() >= 2 && split[0].eq_ignore_ascii_case("foreach") {
        return Some(Token::Invalid); // not used by the renamer patterns
    }
    let first = split[0];
    if first.eq_ignore_ascii_case("else") {
        return Some(Token::Else);
    }
    if first.eq_ignore_ascii_case("end") {
        return Some(Token::End);
    }
    // ${<h1>,address(NIX),</h1>;long(full)}
    let (complex, format) = split_raw(untrimmed, ';', 2);
    let wrapped = split_raw_n(&complex, ',', 3);
    let (prefix, suffix, middle) = if wrapped.len() == 3 {
        (
            Some(unescape_str(&wrapped[0])),
            Some(unescape_str(&wrapped[2])),
            unescape_str(&wrapped[1]),
        )
    } else {
        (None, None, complex.clone())
    };
    let (var, default) = greedy_scan(middle.trim());
    let (renderer, params) = match format {
        Some(f) => {
            let (r, p) = greedy_scan(&f);
            (Some(r), p)
        }
        None => (None, None),
    };
    let var = unescape_str(&var);
    if var.contains(' ') {
        return Some(Token::Invalid);
    }
    Some(Token::Str {
        text: untrimmed.to_string(),
        var,
        default: default.map(|d| unescape_str(&d)),
        prefix,
        suffix,
        renderer,
        params,
    })
}

fn empty_string_token() -> Token {
    Token::Str {
        text: String::new(),
        var: String::new(),
        default: None,
        prefix: None,
        suffix: None,
        renderer: None,
        params: None,
    }
}

fn unescape_str(s: &str) -> String {
    if s.trim().is_empty() {
        return s.to_string();
    }
    unescape(&s.chars().collect::<Vec<_>>())
}

fn find_eq_outside_parens(s: &str) -> Option<usize> {
    // `=(?![^(]*\))`: an `=` that is not followed by `)` before any `(`.
    for (i, c) in s.char_indices() {
        if c != '=' {
            continue;
        }
        let rest = &s[i + 1..];
        let mut inside = false;
        for r in rest.chars() {
            if r == '(' {
                break;
            }
            if r == ')' {
                inside = true;
                break;
            }
        }
        if !inside {
            return Some(i);
        }
    }
    None
}

fn if_cmp_operand(untrimmed: &str) -> Option<Operand> {
    let trimmed = untrimmed.trim();
    let operand = if is_quoted(trimmed) {
        trimmed
    } else {
        untrimmed
    };
    if is_quoted(operand) {
        return Some(Operand::Plain(operand[1..operand.len() - 1].to_string()));
    }
    lex(operand).map(|t| Operand::Expr(Box::new(t)))
}

fn is_quoted(s: &str) -> bool {
    s.len() >= 2 && (s.starts_with('\'') || s.starts_with('"')) && s.ends_with(&s[..1])
}

/// Splits on the first `sep` that is not escaped; returns (head, tail).
fn split_raw(s: &str, sep: char, _max: usize) -> (String, Option<String>) {
    let parts = split_raw_n(s, sep, 2);
    let mut it = parts.into_iter();
    let head = it.next().unwrap_or_default();
    (head, it.next())
}

/// Raw split (escapes kept) into at most `max` parts.
fn split_raw_n(s: &str, sep: char, max: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' {
            cur.push(c);
            escaped = true;
            continue;
        }
        if c == sep && parts.len() + 1 < max {
            parts.push(std::mem::take(&mut cur));
            continue;
        }
        cur.push(c);
    }
    parts.push(cur);
    parts
}

/// `MINI_PARSER.greedyScan(s, "(", ")")`: `name(param)` → (name, param).
fn greedy_scan(s: &str) -> (String, Option<String>) {
    match (s.find('('), s.rfind(')')) {
        (Some(open), Some(close)) if close > open => {
            (s[..open].to_string(), Some(s[open + 1..close].to_string()))
        }
        (Some(open), _) => (s[..open].to_string(), Some(s[open + 1..].to_string())),
        _ => (s.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct M(HashMap<&'static str, Value>);
    impl Model for M {
        fn value(&self, expression: &str, _token: &str) -> Value {
            self.0.get(expression).cloned().unwrap_or(Value::Null)
        }
    }

    fn model() -> M {
        M(HashMap::from([
            ("movie.title", Value::Str("Dune".into())),
            ("movie.year", Value::Int(2021)),
            ("movie.zero", Value::Int(0)),
            ("movie.empty", Value::Str(String::new())),
            ("movie.langs", Value::List(vec!["spa".into(), "eng".into()])),
            ("movie.none", Value::List(vec![])),
            ("movie.format", Value::Str("2160p".into())),
            ("movie.size", Value::Int(4_123_456_789)),
            ("ep.season", Value::Int(3)),
            ("tv.tvdb", Value::Str(String::new())),
            ("tv.tvdb2", Value::Str("81189".into())),
        ]))
    }

    #[test]
    fn plain_values_and_numbers() {
        let m = model();
        assert_eq!(render("${movie.title} (${movie.year})", &m), "Dune (2021)");
        assert_eq!(render("[${movie.zero}]", &m), "[]");
        assert_eq!(render("${movie.missing}x", &m), "x");
        assert_eq!(render("${movie.langs}", &m), "[spa, eng]");
        assert_eq!(render("${movie.none}", &m), "[]");
        assert_eq!(render("${movie.langs;array}", &m), "spa, eng");
    }

    #[test]
    fn prefix_suffix_default() {
        let m = model();
        assert_eq!(render("${ - ,movie.title, - }", &m), " - Dune - ");
        assert_eq!(render("${ - ,movie.empty, - }", &m), "");
        assert_eq!(render("${movie.empty(NIX)}", &m), "NIX");
    }

    #[test]
    fn conditions() {
        let m = model();
        let t = "${if movie.format = \"2160p\"}4k${else}${movie.format}${end}";
        assert_eq!(render(t, &m), "4k");
        let m2 = M(HashMap::from([(
            "movie.format",
            Value::Str("1080p".into()),
        )]));
        assert_eq!(render(t, &m2), "1080p");
        // Palantir's show folder: `= ` with nothing compares with ""
        let t = "${if tv.tvdb = }A${else}B${end}";
        assert_eq!(render(t, &m), "A");
        let t = "${if tv.tvdb2 = }A${else}B${end}";
        assert_eq!(render(t, &m), "B");
        assert_eq!(render("${if movie.title}y${end}", &m), "y");
        assert_eq!(render("${if !movie.title}y${else}n${end}", &m), "n");
        assert_eq!(render("${if movie.none}y${else}n${end}", &m), "n");
        assert_eq!(render("${if movie.zero}y${else}n${end}", &m), "y");
    }

    #[test]
    fn renderers() {
        let m = model();
        assert_eq!(render("${ep.season;number(%02d)}", &m), "03");
        assert_eq!(render("${ep.season;number(%d)}", &m), "3");
        assert_eq!(render("${movie.size;filesize}", &m), "4,12 G");
        assert_eq!(render("${movie.title;upper}", &m), "DUNE");
    }

    #[test]
    fn java_two_decimals() {
        assert_eq!(java_format_fixed2(0.125), "0.13");
        assert_eq!(java_format_fixed2(1.005), "1.01");
        assert_eq!(java_format_fixed2(9.999), "10.00");
        assert_eq!(java_format_fixed2(0.0), "0.00");
        // a float widened to double keeps its binary error: 4.12f = 4.119999885559082
        assert_eq!(java_format_fixed2(4.12f32 as f64), "4.12");
        assert_eq!(render_filesize(&Value::Int(0), None), "0,00 G");
        assert_eq!(render_filesize(&Value::Int(1_500_000_000), None), "1,50 G");
    }

    #[test]
    fn escapes() {
        let m = model();
        assert_eq!(render("a\\\\b", &m), "a\\b");
        assert_eq!(render("\\${movie.title}", &m), "${movie.title}");
    }
}
