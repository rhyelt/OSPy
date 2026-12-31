//! `#[derive(Is)]`: `is_x`, and for variants holding values `as_x`, `as_mut_x`,
//! `expect_x` and `x`. Reads only what the parser's enums contain.

use proc_macro::{Delimiter, TokenStream, TokenTree};
use std::fmt::Write;

#[proc_macro_derive(Is, attributes(is))]
pub fn is(input: TokenStream) -> TokenStream {
    let mut tokens = input.into_iter().skip_while(|t| t.to_string() != "enum").skip(1);
    let name = tokens.next().expect("`Is` can be applied only on enums").to_string();
    let (mut params, mut names) = (String::new(), String::new());
    let mut body = None;
    let mut generics = Vec::new();
    for t in tokens {
        match t {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => body = Some(g.stream()),
            other => generics.push(other),
        }
    }
    if generics.first().map_or(false, |t| t.to_string() == "<") {
        for param in split(generics[1..generics.len() - 1].iter().cloned()) {
            // `R: Bound = Default` keeps the bound in `impl<..>` and only the name after it.
            let kept: TokenStream = param.iter().take_while(|t| t.to_string() != "=").cloned().collect();
            write!(params, "{kept},").unwrap();
            let lifetime = param[0].to_string() == "'";
            let name: TokenStream = param.into_iter().take(if lifetime { 2 } else { 1 }).collect();
            write!(names, "{name},").unwrap();
        }
    }
    assert!(!generics.iter().any(|t| t.to_string() == "where"), "`Is` stub: `where` is not supported");

    let mut out = format!("impl<{params}> {name}<{names}> {{");
    for variant in split(body.expect("an enum has a body")) {
        let mut renamed = None;
        let mut rest = variant.into_iter().peekable();
        // Attributes: only `#[is(name = "..")]` matters.
        while rest.next_if(|t| t.to_string() == "#").is_some() {
            let Some(TokenTree::Group(attr)) = rest.next() else { panic!("an attribute has brackets") };
            let mut inner = attr.stream().into_iter();
            if inner.next().map_or(false, |t| t.to_string() == "is") {
                let Some(TokenTree::Group(args)) = inner.next() else { panic!("expected is(name = \"..\")") };
                let value = args.stream().into_iter().nth(2).expect("expected is(name = \"..\")");
                renamed = Some(value.to_string().trim_matches('"').to_string());
            }
        }
        let variant = rest.next().expect("a variant has a name").to_string();
        let x = renamed.unwrap_or_else(|| snake(&variant));
        write!(out, "#[inline] pub const fn is_{x}(&self) -> bool {{ matches!(self, Self::{variant} {{ .. }}) }}").unwrap();
        let fields = match rest.next() {
            Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis => split(g.stream()),
            _ => continue,
        };
        let types: Vec<String> = fields.into_iter().map(|f| f.into_iter().collect::<TokenStream>().to_string()).collect();
        let tuple = |prefix: &str| {
            let all: Vec<String> = types.iter().map(|t| format!("{prefix}{t}")).collect();
            if all.len() == 1 { all[0].clone() } else { format!("({})", all.join(",")) }
        };
        let bound: Vec<String> = (0..types.len()).map(|i| format!("v{i}")).collect();
        let bound = bound.join(",");
        let (value, shared, unique) = (tuple(""), tuple("&"), tuple("&mut "));
        write!(
            out,
            "#[inline] pub fn as_{x}(&self) -> Option<{shared}> {{ match self {{ Self::{variant}({bound}) => Some(({bound})), _ => None }} }}
             #[inline] pub fn as_mut_{x}(&mut self) -> Option<{unique}> {{ match self {{ Self::{variant}({bound}) => Some(({bound})), _ => None }} }}
             #[inline] pub fn expect_{x}(self) -> {value} where Self: ::std::fmt::Debug {{
                 match self {{ Self::{variant}({bound}) => ({bound}), _ => panic!(\"called expect_{x} on {{:?}}\", self) }}
             }}
             #[inline] pub fn {x}(self) -> Option<{value}> {{ match self {{ Self::{variant}({bound}) => Some(({bound})), _ => None }} }}"
        )
        .unwrap();
    }
    out.push('}');
    out.parse().expect("`Is` stub wrote bad code")
}

/// Splits at the commas that are not inside `<..>`; brackets are already grouped.
fn split(tokens: impl IntoIterator<Item = TokenTree>) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    let mut depth = 0;
    for t in tokens {
        match t.to_string().as_str() {
            "<" => depth += 1,
            ">" => depth -= 1,
            "," if depth == 0 => {
                parts.push(Vec::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().unwrap().push(t);
    }
    parts.retain(|p| !p.is_empty());
    parts
}

/// `FStringStart` becomes `f_string_start`.
fn snake(name: &str) -> String {
    let c: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for i in 0..c.len() {
        let starts_word = i > 0
            && c[i].is_uppercase()
            && (!c[i - 1].is_uppercase() || c.get(i + 1).map_or(false, |n| n.is_lowercase()));
        if starts_word && c[i - 1] != '_' {
            out.push('_');
        }
        out.extend(c[i].to_lowercase());
    }
    out
}
