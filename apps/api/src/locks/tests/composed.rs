//! Recover static SQL from Rust expressions before matching lock clauses. Runtime arguments
//! retain their expression spelling in the fingerprint. Literal macro parameters are expanded
//! at their invocation, including inside nested concat! and format! calls.
use std::{collections::HashMap, sync::LazyLock};

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use regex::Regex;

type Bindings = HashMap<String, String>;

fn ident(token: Option<&TokenTree>) -> Option<String> {
    match token? {
        TokenTree::Ident(id) => Some(id.to_string()),
        _ => None,
    }
}

fn punct(token: Option<&TokenTree>, ch: char) -> bool {
    matches!(token, Some(TokenTree::Punct(p)) if p.as_char() == ch)
}

pub(super) fn string(token: &TokenTree) -> Option<String> {
    let TokenTree::Literal(literal) = token else {
        return None;
    };
    syn::parse_str::<syn::LitStr>(&literal.to_string())
        .ok()
        .map(|s| s.value())
}

fn spelling(tokens: &[TokenTree]) -> String {
    tokens.iter().cloned().collect::<TokenStream>().to_string()
}

fn arguments(group: &Group) -> Vec<Vec<TokenTree>> {
    let tokens: Vec<_> = group.stream().into_iter().collect();
    tokens
        .split(|t| punct(Some(t), ','))
        .filter(|arg| !arg.is_empty())
        .map(<[_]>::to_vec)
        .collect()
}

fn joined(parts: &Group, method: &proc_macro2::Ident, args: &Group, bindings: &Bindings) -> Option<String> {
    if parts.delimiter() != Delimiter::Bracket || args.delimiter() != Delimiter::Parenthesis {
        return None;
    }
    let sep = match (method.to_string().as_str(), arguments(args).as_slice()) {
        ("concat", []) => String::new(),
        ("join", [sep]) => value(sep, bindings)?,
        _ => return None,
    };
    let parts = arguments(parts)
        .iter()
        .map(|part| value(part, bindings))
        .collect::<Option<Vec<_>>>()?;
    Some(parts.join(&sep))
}

fn value(tokens: &[TokenTree], bindings: &Bindings) -> Option<String> {
    match tokens {
        [
            TokenTree::Group(parts),
            dot,
            TokenTree::Ident(method),
            TokenTree::Group(args),
        ] if punct(Some(dot), '.') => joined(parts, method, args, bindings),
        [single] => string(single).or_else(|| bindings.get(&ident(Some(single))?).cloned()),
        [dollar, param] if punct(Some(dollar), '$') => bindings.get(&ident(Some(param))?).cloned(),
        [TokenTree::Ident(name), bang, TokenTree::Group(group)] if punct(Some(bang), '!') => {
            let variants = compose(&name.to_string(), group, bindings)?;
            let [sql] = variants.as_slice() else { return None };
            Some(sql.clone())
        }
        _ => None,
    }
}

#[allow(clippy::expect_used)]
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{|\}\}|\{([^{}:]*)[^{}]*\}").expect("format field"));

/// A conditional format argument contributes a separate complete statement for each literal arm.
fn argument_values(tokens: &[TokenTree], bindings: &Bindings) -> Vec<String> {
    if let [
        TokenTree::Ident(keyword),
        _condition @ ..,
        then_arm,
        TokenTree::Ident(otherwise),
        else_arm,
    ] = tokens
        && keyword == "if"
        && otherwise == "else"
        && let (Some(yes), Some(no)) = (branch_value(then_arm, bindings), branch_value(else_arm, bindings))
    {
        return vec![yes, no];
    }
    if let [TokenTree::Ident(name), bang, TokenTree::Group(group)] = tokens
        && punct(Some(bang), '!')
        && let Some(variants) = compose(&name.to_string(), group, bindings)
    {
        return variants;
    }
    vec![value(tokens, bindings).unwrap_or_else(|| spelling(tokens))]
}

fn render_format(template: &str, args: &Bindings, bindings: &Bindings) -> String {
    let mut next = 0;
    FIELD
        .replace_all(template, |caps: &regex::Captures<'_>| {
            let Some(key) = caps.get(1) else {
                return if caps.get(0).is_some_and(|m| m.as_str() == "{{") {
                    "{".into()
                } else {
                    "}".into()
                };
            };
            let key = key.as_str();
            let value = if key.is_empty() {
                next += 1;
                args.get(&(next - 1).to_string())
            } else {
                args.get(key).or_else(|| bindings.get(key))
            };
            value.cloned().unwrap_or_else(|| format!("{{{key}}}"))
        })
        .into_owned()
}

fn compose(name: &str, group: &Group, bindings: &Bindings) -> Option<Vec<String>> {
    let args = arguments(group);
    let (first, rest) = args.split_first()?;
    match name {
        "concat" => Some(vec![
            args.iter()
                .map(|arg| value(arg, bindings).unwrap_or_else(|| spelling(arg)))
                .collect(),
        ]),
        "format" | "format_args" => {
            let template = value(first, bindings)?;
            let mut choices = vec![Bindings::new()];
            let mut positional = 0;
            for arg in rest {
                let (key, expr) = if let [TokenTree::Ident(key), equal, expr @ ..] = arg.as_slice()
                    && punct(Some(equal), '=')
                {
                    (key.to_string(), expr)
                } else {
                    let key = positional.to_string();
                    positional += 1;
                    (key, arg.as_slice())
                };
                let values = argument_values(expr, bindings);
                let mut expanded = Vec::new();
                for choice in choices {
                    for v in &values {
                        let mut next = choice.clone();
                        next.insert(key.clone(), v.clone());
                        expanded.push(next);
                    }
                }
                choices = expanded;
            }
            Some(
                choices
                    .iter()
                    .map(|args| render_format(&template, args, bindings))
                    .collect(),
            )
        }
        _ => None,
    }
}

#[derive(Clone)]
struct LiteralMacro {
    params: Vec<String>,
    body: Group,
}

fn literal_macro(def: &Group) -> Option<LiteralMacro> {
    let arm: Vec<_> = def.stream().into_iter().collect();
    let [TokenTree::Group(pattern), eq, arrow, TokenTree::Group(body), tail @ ..] = arm.as_slice() else {
        return None;
    };
    if !(punct(Some(eq), '=') && punct(Some(arrow), '>') && tail.iter().all(|t| punct(Some(t), ';'))) {
        return None;
    }
    let params = arguments(pattern)
        .iter()
        .map(|arg| match arg.as_slice() {
            [dollar, name, colon, TokenTree::Ident(kind)]
                if punct(Some(dollar), '$') && punct(Some(colon), ':') && kind == "literal" =>
            {
                ident(Some(name))
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(LiteralMacro {
        params,
        body: body.clone(),
    })
}

fn branch_value(token: &TokenTree, bindings: &Bindings) -> Option<String> {
    let TokenTree::Group(group) = token else { return None };
    if group.delimiter() != Delimiter::Brace {
        return None;
    }
    value(&group.stream().into_iter().collect::<Vec<_>>(), bindings)
}

fn walk(
    stream: TokenStream,
    bindings: &Bindings,
    macros: &HashMap<String, LiteralMacro>,
    file: &str,
    function: &str,
    sites: &mut Vec<String>,
) {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut bindings = bindings.clone();
    let mut macros = macros.clone();
    // Constants and literal-forwarding macros may be referenced throughout the item.
    for index in 0..tokens.len() {
        let rest = tokens.get(index..).unwrap_or_default();
        match rest {
            [
                TokenTree::Ident(def),
                bang,
                TokenTree::Ident(name),
                TokenTree::Group(group),
                ..,
            ] if def == "macro_rules" && punct(Some(bang), '!') => {
                if let Some(mac) = literal_macro(group) {
                    macros.insert(name.to_string(), mac);
                }
            }
            [TokenTree::Ident(kind), TokenTree::Ident(name), ..] if kind == "const" => {
                let expr: Vec<_> = rest
                    .iter()
                    .take_while(|t| !punct(Some(t), ';'))
                    .skip_while(|t| !punct(Some(t), '='))
                    .skip(1)
                    .cloned()
                    .collect();
                if let Some(v) = value(&expr, &bindings) {
                    bindings.insert(name.to_string(), v);
                }
            }
            _ => {}
        }
    }
    let mut remaining = tokens.as_slice();
    let mut declaration = None;
    while let Some((token, rest)) = remaining.split_first() {
        match remaining {
            [
                TokenTree::Group(parts),
                dot,
                TokenTree::Ident(method),
                TokenTree::Group(args),
                tail @ ..,
            ] if punct(Some(dot), '.')
                && let Some(sql) = joined(parts, method, args, &bindings) =>
            {
                super::literal_sites(&sql, file, function, sites);
                remaining = tail;
                continue;
            }
            [
                TokenTree::Ident(def),
                bang,
                TokenTree::Ident(name),
                TokenTree::Group(_),
                tail @ ..,
            ] if def == "macro_rules" && punct(Some(bang), '!') && macros.contains_key(&name.to_string()) => {
                remaining = tail;
                continue;
            }
            [TokenTree::Ident(name), bang, TokenTree::Group(group), tail @ ..] if punct(Some(bang), '!') => {
                if let Some(variants) = compose(&name.to_string(), group, &bindings) {
                    for sql in variants {
                        super::literal_sites(&sql, file, function, sites);
                    }
                    remaining = tail;
                    continue;
                }
                if let Some(mac) = macros.get(&name.to_string()) {
                    let mut bound = bindings.clone();
                    for (param, arg) in mac.params.iter().zip(arguments(group)) {
                        bound.insert(param.clone(), value(&arg, &bindings).unwrap_or_else(|| spelling(&arg)));
                    }
                    // The macro expands to its body, at the calling function.
                    let mut inner = macros.clone();
                    inner.remove(&name.to_string());
                    walk(mac.body.stream(), &bound, &inner, file, function, sites);
                    remaining = tail;
                    continue;
                }
            }
            [TokenTree::Ident(kind), TokenTree::Ident(name), equal, expr @ ..]
                if kind == "let" && punct(Some(equal), '=') =>
            {
                let end = expr.iter().position(|t| punct(Some(t), ';')).unwrap_or(expr.len());
                let expr = expr.get(..end).unwrap_or_default();
                if let Some(v) = value(expr, &bindings) {
                    bindings.insert(name.to_string(), v);
                } else if matches!(expr.first(),Some(TokenTree::Ident(id)) if id=="if") {
                    // Keep both alternatives and the predicate in a dynamic SQL fragment.
                    let variants: Vec<_> = expr.iter().filter_map(|t| branch_value(t, &bindings)).collect();
                    if !variants.is_empty() {
                        bindings.insert(name.to_string(), format!("{} [{}]", variants.join(" "), spelling(expr)));
                    }
                } else {
                    bindings.remove(&name.to_string());
                }
            }
            _ => {}
        }
        match token {
            TokenTree::Punct(p) if p.as_char() == '#' => {
                let attrs = if punct(rest.first(), '!') {
                    rest.get(1..).unwrap_or_default()
                } else {
                    rest
                };
                if let Some((TokenTree::Group(g), tail)) = attrs.split_first()
                    && g.delimiter() == Delimiter::Bracket
                {
                    remaining = tail;
                    continue;
                }
            }
            TokenTree::Ident(id) if id == "fn" => declaration = ident(rest.first()),
            TokenTree::Punct(p) if p.as_char() == ';' => declaration = None,
            TokenTree::Group(g) => {
                let body = (g.delimiter() == Delimiter::Brace)
                    .then(|| declaration.take())
                    .flatten();
                walk(
                    g.stream(),
                    &bindings,
                    &macros,
                    file,
                    body.as_deref().unwrap_or(function),
                    sites,
                );
            }
            _ => {
                if let Some(sql) = string(token) {
                    super::literal_sites(&sql, file, function, sites);
                }
            }
        }
        remaining = rest;
    }
}

pub(super) fn scan_tokens(stream: TokenStream, file: &str, function: &str, sites: &mut Vec<String>) {
    walk(stream, &Bindings::new(), &HashMap::new(), file, function, sites);
}
