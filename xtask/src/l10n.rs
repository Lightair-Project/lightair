//! `cargo xtask l10n-check`: the app's messages (crates/lightair-app/locales/<language>/*.ftl,
//! docs/plans/localisation.md) against the code that uses them. Fails when a message file
//! doesn't parse or isn't built in, a key the code uses (`t!("key", name = …)`) is missing from
//! English, English uses a placeholder the code doesn't give, or another language uses a
//! placeholder that neither English nor the code has. Notes messages another language has that
//! English doesn't, and how much of English each language covers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use fluent_syntax::ast;

const SOURCE: &str = "en";

/// A language's messages: key ("id" or "id.attribute") → the placeholders it uses.
type Messages = BTreeMap<String, BTreeSet<String>>;

pub fn check(root: &Path) -> anyhow::Result<()> {
    let app = root.join("crates/lightair-app");
    let locales = app.join("locales");
    let table = std::fs::read_to_string(app.join("src/l10n/mod.rs"))?;
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let mut languages: BTreeMap<String, Messages> = BTreeMap::new();
    for dir in sorted(&locales)? {
        let Some(language) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
        if !dir.is_dir() {
            continue;
        }
        let messages = languages.entry(language.clone()).or_default();
        for file in sorted(&dir)?.into_iter().filter(|f| f.extension().is_some_and(|e| e == "ftl")) {
            let name = format!("locales/{language}/{}", file.file_name().unwrap().to_string_lossy());
            if !table.contains(&format!("\"../../{name}\"")) {
                errors
                    .push(format!("{name} isn't built in: list it in crates/lightair-app/src/l10n/mod.rs (RESOURCES)"));
            }
            let text = std::fs::read_to_string(&file)?;
            let resource = match fluent_syntax::parser::parse(text.as_str()) {
                Ok(r) => r,
                Err((r, errs)) => {
                    for e in errs {
                        errors.push(format!("{name}: doesn't parse at bytes {:?}: {:?}", e.pos, e.kind));
                    }
                    r
                }
            };
            for entry in &resource.body {
                if let ast::Entry::Message(m) = entry {
                    let id = m.id.name.to_string();
                    if let Some(value) = &m.value {
                        add(messages, &id, value, &name, &mut errors);
                    }
                    for a in &m.attributes {
                        add(messages, &format!("{id}.{}", a.id.name), &a.value, &name, &mut errors);
                    }
                }
            }
        }
    }
    let empty = Messages::new();
    let en = languages.get(SOURCE).unwrap_or(&empty);
    if en.is_empty() {
        errors.push(format!("no English messages (locales/{SOURCE}/*.ftl)"));
    }

    // the keys the code uses, and the placeholders it gives each
    let mut used: BTreeMap<String, (BTreeSet<String>, String)> = BTreeMap::new();
    for file in rust_files(&app.join("src"))? {
        let text = std::fs::read_to_string(&file)?;
        let rel = file.strip_prefix(root).unwrap_or(&file).display().to_string();
        for (n, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let mut rest = line;
            while let Some(at) = rest.find("t!(") {
                // `t!` itself, not the end of another name (`format!(`)
                let before = rest[..at].chars().next_back();
                rest = &rest[at + 3..];
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                // the call may run over lines: read from here to its closing bracket
                let from = text.lines().skip(n).collect::<Vec<_>>().join("\n");
                let call = &from[line.len() - rest.len()..];
                if let Some((key, args)) = parse_call(call) {
                    let at = format!("{rel}:{}", n + 1);
                    used.entry(key).or_insert_with(|| (BTreeSet::new(), at)).0.extend(args);
                }
            }
        }
    }
    for (key, (args, at)) in &used {
        match en.get(key) {
            None => errors.push(format!("{at}: \"{key}\" isn't in English (locales/{SOURCE}/*.ftl)")),
            Some(vars) => {
                for v in vars.difference(args) {
                    errors.push(format!("{at}: \"{key}\" in English uses {{ ${v} }}, which the code doesn't give"));
                }
            }
        }
    }

    for (language, messages) in languages.iter().filter(|(l, _)| l.as_str() != SOURCE) {
        for (key, vars) in messages {
            let Some(en_vars) = en.get(key) else {
                notes.push(format!("{language}: \"{key}\" isn't in English any more"));
                continue;
            };
            let given = used.get(key).map(|(a, _)| a);
            for v in vars.iter().filter(|v| !en_vars.contains(*v) && given.is_none_or(|g| !g.contains(*v))) {
                errors.push(format!("{language}: \"{key}\" uses {{ ${v} }}, which English and the code don't have"));
            }
        }
        let done = en.keys().filter(|k| messages.contains_key(*k)).count();
        notes.push(format!("{language}: {done} of {} messages", en.len()));
    }

    for n in &notes {
        eprintln!("l10n: {n}");
    }
    for e in &errors {
        eprintln!("l10n error: {e}");
    }
    anyhow::ensure!(errors.is_empty(), "{} localisation problem(s)", errors.len());
    eprintln!("l10n: {} keys used, {} English messages, {} languages", used.len(), en.len(), languages.len());
    Ok(())
}

fn add(messages: &mut Messages, key: &str, pattern: &ast::Pattern<&str>, file: &str, errors: &mut Vec<String>) {
    let mut vars = BTreeSet::new();
    pattern_vars(pattern, &mut vars);
    if messages.insert(key.to_string(), vars).is_some() {
        errors.push(format!("{file}: \"{key}\" is written twice"));
    }
}

fn pattern_vars(pattern: &ast::Pattern<&str>, vars: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let ast::PatternElement::Placeable { expression } = element {
            expression_vars(expression, vars);
        }
    }
}

fn expression_vars(expression: &ast::Expression<&str>, vars: &mut BTreeSet<String>) {
    match expression {
        ast::Expression::Select { selector, variants } => {
            inline_vars(selector, vars);
            for v in variants {
                pattern_vars(&v.value, vars);
            }
        }
        ast::Expression::Inline(e) => inline_vars(e, vars),
    }
}

fn inline_vars(expression: &ast::InlineExpression<&str>, vars: &mut BTreeSet<String>) {
    match expression {
        ast::InlineExpression::VariableReference { id } => {
            vars.insert(id.name.to_string());
        }
        ast::InlineExpression::FunctionReference { arguments, .. } => {
            for a in &arguments.positional {
                inline_vars(a, vars);
            }
            for a in &arguments.named {
                inline_vars(&a.value, vars);
            }
        }
        // a term's arguments are given here; its own placeholders are its own
        ast::InlineExpression::TermReference { arguments: Some(arguments), .. } => {
            for a in &arguments.positional {
                inline_vars(a, vars);
            }
            for a in &arguments.named {
                inline_vars(&a.value, vars);
            }
        }
        ast::InlineExpression::Placeable { expression } => expression_vars(expression, vars),
        _ => {}
    }
}

/// A `t!(` call's key and the placeholders it names, from the text just after `t!(`: `"key")` or
/// `"key", name = value, …)`. `None` for anything else (the macro's own definition).
fn parse_call(call: &str) -> Option<(String, BTreeSet<String>)> {
    let call = call.trim_start();
    let call = call.strip_prefix('"')?;
    let end = call.find('"')?;
    let key = call[..end].to_string();
    let mut args = BTreeSet::new();
    let (mut depth, mut in_string, mut start_of_arg) = (0usize, false, false);
    let mut chars = call[end + 1..].char_indices().peekable();
    let rest = &call[end + 1..];
    while let Some((i, c)) = chars.next() {
        if in_string {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => break,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => start_of_arg = true,
            c if start_of_arg && (c.is_alphabetic() || c == '_') => {
                start_of_arg = false;
                let name: String = rest[i..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                let after = rest[i + name.len()..].trim_start();
                if after.starts_with('=') && !after.starts_with("==") {
                    args.insert(name);
                }
            }
            c if !c.is_whitespace() => start_of_arg = false,
            _ => {}
        }
    }
    Some((key, args))
}

fn sorted(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    v.sort();
    Ok(v)
}

fn rust_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in sorted(dir)? {
        if p.is_dir() {
            out.extend(rust_files(&p)?);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
    Ok(out)
}
