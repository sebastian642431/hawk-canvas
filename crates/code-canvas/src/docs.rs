use crate::versions::{self, Registry};

#[derive(Clone, Debug, PartialEq)]
pub struct Docs {
    pub url: String,
    pub label: String,
}

const LONGEST: usize = 64;
const LONGEST_PACKAGE: usize = 214;
const STANDARD: [&str; 3] = ["std", "core", "alloc"];
const LOCAL: [&str; 4] = ["crate", "self", "super", "Self"];

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn crate_name_ok(name: &str) -> bool {
    name.len() <= LONGEST
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn symbol_ok(symbol: &str) -> bool {
    !symbol.is_empty() && symbol.len() <= LONGEST && symbol.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn crate_docs(name: &str, symbol: Option<&str>) -> Option<String> {
    if !crate_name_ok(name) {
        return None;
    }
    let symbol = symbol.filter(|symbol| symbol_ok(symbol) && *symbol != name);
    if STANDARD.contains(&name) {
        return Some(match symbol {
            Some(symbol) => format!("https://doc.rust-lang.org/{name}/?search={symbol}"),
            None => format!("https://doc.rust-lang.org/{name}/"),
        });
    }
    Some(match symbol {
        Some(symbol) => format!("https://docs.rs/{name}/latest/{}/?search={symbol}", name.replace('-', "_")),
        None => format!("https://docs.rs/{name}"),
    })
}

fn package_part_ok(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with(['.', '_'])
        && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
}

pub fn npm_docs(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > LONGEST_PACKAGE {
        return None;
    }
    let fine = match name.strip_prefix('@') {
        Some(scoped) => match scoped.split_once('/') {
            Some((scope, package)) => package_part_ok(scope) && package_part_ok(package),
            None => false,
        },
        None => package_part_ok(name),
    };
    fine.then(|| format!("https://www.npmjs.com/package/{name}"))
}

pub fn mdn_docs(term: &str) -> Option<String> {
    let fine = !term.is_empty()
        && term.len() <= LONGEST
        && term.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    fine.then(|| format!("https://developer.mozilla.org/en-US/search?q={term}"))
}

pub fn dependency(registry: Registry, name: &str) -> Option<Docs> {
    let url = match registry {
        Registry::Crates => crate_docs(name, None)?,
        Registry::Npm => npm_docs(name)?,
        _ => return None,
    };
    Some(Docs { url, label: name.to_string() })
}

pub fn in_manifest(file_name: &str, text: &str, line: usize) -> Option<Docs> {
    let found = versions::dependencies(file_name, text);
    let found = found.iter().find(|dependency| dependency.line as usize == line)?;
    dependency(found.registry, &found.name)
}

fn word_around(chars: &[char], col: usize) -> (usize, usize) {
    let col = col.min(chars.len());
    let from = (0..col).rev().take_while(|&k| word_char(chars[k])).last().unwrap_or(col);
    let to = (col..chars.len()).take_while(|&k| word_char(chars[k])).last().map_or(col, |k| k + 1);
    (from, to)
}

fn made(url: Option<String>, label: String) -> Option<Docs> {
    url.map(|url| Docs { url, label })
}

pub fn at(file_name: &str, line: &str, col: usize) -> Option<Docs> {
    let ext = file_name.rsplit_once('.')?.1.to_ascii_lowercase();
    let chars: Vec<char> = line.chars().collect();
    let (from, to) = word_around(&chars, col);
    let word: String = chars[from..to].iter().collect();
    match ext.as_str() {
        "rs" => in_rust(&chars, (from, to), &word),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte" => in_script(line, &word),
        "html" | "htm" | "css" | "scss" | "less" => made(mdn_docs(&word), word),
        _ => None,
    }
}

fn path_before(chars: &[char], from: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut at = from;
    while at >= 2 && chars[at - 2] == ':' && chars[at - 1] == ':' {
        let end = at - 2;
        let start = (0..end).rev().take_while(|&k| word_char(chars[k])).last().unwrap_or(end);
        if start == end {
            break;
        }
        found.push(chars[start..end].iter().collect());
        at = start;
    }
    found.reverse();
    found
}

fn in_rust(chars: &[char], (from, to): (usize, usize), word: &str) -> Option<Docs> {
    let line: String = chars.iter().collect();
    let line = line.trim_start();
    let line = line.strip_prefix("pub ").unwrap_or(line);
    let import = line.strip_prefix("use ").or_else(|| line.strip_prefix("extern crate "));
    let first = match import {
        Some(rest) => {
            let rest = rest.trim_start().trim_start_matches("::");
            rest.chars().take_while(|c| word_char(*c)).collect::<String>()
        }
        None => match path_before(chars, from).into_iter().next() {
            Some(first) => first,
            None if chars[to..].starts_with(&[':', ':']) => word.to_string(),
            None => String::new(),
        },
    };
    if LOCAL.contains(&first.as_str()) {
        return None;
    }
    let first = match first.starts_with(|c: char| c.is_uppercase()) {
        true => String::new(),
        false => first,
    };
    if first.is_empty() {
        return match word.chars().count() >= 2 {
            true => made(crate_docs("std", Some(word)), format!("std: {word}")),
            false => None,
        };
    }
    let symbol = Some(word).filter(|word| !word.is_empty() && *word != first);
    let label = match symbol {
        Some(symbol) => format!("{first}: {symbol}"),
        None => first.clone(),
    };
    made(crate_docs(&first, symbol), label)
}

fn specifier(line: &str) -> Option<&str> {
    const OPENS: [&str; 8] =
        ["from '", "from \"", "require('", "require(\"", "import('", "import(\"", "import '", "import \""];
    let (at, open) = OPENS.iter().filter_map(|open| line.find(open).map(|at| (at, *open))).min_by_key(|(at, _)| *at)?;
    let rest = &line[at + open.len()..];
    Some(&rest[..rest.find(['\'', '"'])?])
}

pub fn package_of(specifier: &str) -> Option<&str> {
    if specifier.starts_with(['.', '/']) || specifier.contains(':') || specifier.contains('\\') {
        return None;
    }
    let mut parts = specifier.splitn(3, '/');
    let first = parts.next()?;
    match first.starts_with('@') {
        true => {
            let second = parts.next()?;
            Some(&specifier[..first.len() + 1 + second.len()])
        }
        false => Some(first),
    }
}

fn in_script(line: &str, word: &str) -> Option<Docs> {
    match specifier(line) {
        Some(spec) => {
            let package = package_of(spec)?;
            made(npm_docs(package), package.to_string())
        }
        None => made(mdn_docs(word), word.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_and_a_symbol_map_to_docs_rs() {
        assert_eq!(crate_docs("tokio", None).as_deref(), Some("https://docs.rs/tokio"));
        assert_eq!(
            crate_docs("serde-json", Some("from_str")).as_deref(),
            Some("https://docs.rs/serde-json/latest/serde_json/?search=from_str")
        );
        assert_eq!(
            crate_docs("std", Some("HashMap")).as_deref(),
            Some("https://doc.rust-lang.org/std/?search=HashMap")
        );
    }

    #[test]
    fn a_name_that_is_not_ascii_or_is_odd_gets_no_docs() {
        assert_eq!(crate_docs("tókio", None), None);
        assert_eq!(crate_docs("a/b", None), None);
        assert_eq!(crate_docs("", None), None);
        assert_eq!(crate_docs("tokio", Some("ñu")).as_deref(), Some("https://docs.rs/tokio"));
        assert_eq!(crate_docs("tokio", Some("a?b#c")).as_deref(), Some("https://docs.rs/tokio"));
        assert_eq!(npm_docs("réact"), None);
        assert_eq!(npm_docs("react dom"), None);
        assert_eq!(npm_docs("../x"), None);
        assert_eq!(npm_docs("@scope"), None);
        assert_eq!(mdn_docs("fétch"), None);
        assert_eq!(mdn_docs("a b"), None);
    }

    #[test]
    fn npm_names_and_scopes() {
        assert_eq!(npm_docs("react").as_deref(), Some("https://www.npmjs.com/package/react"));
        assert_eq!(npm_docs("@types/node").as_deref(), Some("https://www.npmjs.com/package/@types/node"));
        assert_eq!(package_of("@babel/core/lib/x"), Some("@babel/core"));
        assert_eq!(package_of("lodash/fp"), Some("lodash"));
        assert_eq!(package_of("./local"), None);
        assert_eq!(package_of("node:fs"), None);
        assert_eq!(package_of("@only"), None);
    }

    #[test]
    fn mdn_searches_a_web_platform_name() {
        assert_eq!(mdn_docs("fetch").as_deref(), Some("https://developer.mozilla.org/en-US/search?q=fetch"));
        assert!(mdn_docs("Array.prototype.map").is_some());
    }

    #[test]
    fn a_rust_line_names_its_crate() {
        let line = "use tokio::sync::mpsc;";
        let docs = at("main.rs", line, line.find("mpsc").unwrap() + 1).unwrap();
        assert_eq!(docs.url, "https://docs.rs/tokio/latest/tokio/?search=mpsc");
        let docs = at("main.rs", line, 5).unwrap();
        assert_eq!(docs.url, "https://docs.rs/tokio");
        let line = "let v = serde_json::from_str(text);";
        let docs = at("lib.rs", line, line.find("from_str").unwrap() + 2).unwrap();
        assert_eq!(docs.url, "https://docs.rs/serde_json/latest/serde_json/?search=from_str");
        assert_eq!(at("lib.rs", "use crate::page::Page;", 14), None);
        assert_eq!(at("lib.rs", "use super::*;", 5), None);
        let docs = at("lib.rs", "let map: HashMap<u8, u8>;", 10).unwrap();
        assert_eq!(docs.url, "https://doc.rust-lang.org/std/?search=HashMap");
    }

    #[test]
    fn a_script_line_names_its_package_or_a_web_name() {
        let line = "import { useState } from 'react';";
        assert_eq!(at("app.tsx", line, 10).unwrap().url, "https://www.npmjs.com/package/react");
        let line = "const x = require(\"@scope/pkg/deep\");";
        assert_eq!(at("a.js", line, 3).unwrap().url, "https://www.npmjs.com/package/@scope/pkg");
        assert_eq!(at("a.ts", "import x from './local';", 3), None);
        let line = "await fetch(url)";
        assert_eq!(at("a.ts", line, 8).unwrap().url, "https://developer.mozilla.org/en-US/search?q=fetch");
        assert_eq!(at("page.css", "display: grid;", 10).unwrap().label, "grid");
        assert_eq!(at("notes.txt", "fetch", 2), None);
    }

    #[test]
    fn a_dependency_line_of_a_manifest_opens_its_registry_page() {
        let text = "[package]\nname = \"x\"\n\n[dependencies]\nserde = \"1\"\ntokio = { version = \"1\" }\n";
        let docs = in_manifest("Cargo.toml", text, 4).unwrap();
        assert_eq!((docs.url.as_str(), docs.label.as_str()), ("https://docs.rs/serde", "serde"));
        assert_eq!(in_manifest("Cargo.toml", text, 5).unwrap().url, "https://docs.rs/tokio");
        assert_eq!(in_manifest("Cargo.toml", text, 1), None);
        let json = "{\n  \"dependencies\": {\n    \"react\": \"^18.0.0\"\n  }\n}\n";
        assert_eq!(in_manifest("package.json", json, 2).unwrap().url, "https://www.npmjs.com/package/react");
        assert_eq!(dependency(Registry::PyPI, "requests"), None);
    }
}
