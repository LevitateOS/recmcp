//! The files of the pages: plain ES modules, compiled into the program.
//!
//! A path is an address from `/`, as `/kit/dom.js`, and the modules import one
//! another by it. The files under `/pages/` are the pages. The shared files
//! reach what is different in each program through three modules that every
//! program brings itself: `/api.js` (asking and changing), `/kit/frame.js`
//! (moving between pages) and `/kit/shell.js` (where software can be, and the
//! words for it). Their exports are the same everywhere.
//!
//! [`document`] puts them all into the one HTML document a host shows.

/// A file: its address and its bytes. The builder finds embedded files by
/// reading this source, so each `include_bytes!` is one plain string on one
/// line.
pub type File = (&'static str, &'static [u8]);

/// The same in every program, and served by recweb at these addresses.
#[rustfmt::skip]
pub static SHARED: &[File] = &[
    ("/style.css", include_bytes!("../web/style.css")),
    ("/kit/dom.js", include_bytes!("../web/kit/dom.js")),
    ("/kit/panel.js", include_bytes!("../web/kit/panel.js")),
    ("/kit/table.js", include_bytes!("../web/kit/table.js")),
    ("/kit/steps.js", include_bytes!("../web/kit/steps.js")),
    ("/kit/before.js", include_bytes!("../web/kit/before.js")),
    ("/kit/words.js", include_bytes!("../web/kit/words.js")),
    ("/kit/run.js", include_bytes!("../web/kit/run.js")),
    ("/pages/browse.js", include_bytes!("../web/pages/browse.js")),
    ("/pages/program.js", include_bytes!("../web/pages/program.js")),
    ("/pages/installed.js", include_bytes!("../web/pages/installed.js")),
    ("/pages/storage.js", include_bytes!("../web/pages/storage.js")),
    ("/pages/sources.js", include_bytes!("../web/pages/sources.js")),
    ("/pages/run.js", include_bytes!("../web/pages/run.js")),
];

/// What the view in a chat has beside them. A file of the same address in
/// [`crate::Surface::files`] takes its place.
#[cfg(not(feature = "system"))]
#[rustfmt::skip]
pub static VIEW: &[File] = &[
    ("/index.html", include_bytes!("../web/index.html")),
    ("/app.js", include_bytes!("../web/app.js")),
    ("/api.js", include_bytes!("../web/api.js")),
    ("/host.js", include_bytes!("../web/host.js")),
    ("/kit/frame.js", include_bytes!("../web/kit/frame.js")),
    ("/kit/shell.js", include_bytes!("../web/kit/shell.js")),
    ("/pages/overview.js", include_bytes!("../web/pages/overview.js")),
    ("/pages/files.js", include_bytes!("../web/pages/files.js")),
    ("/pages/processes.js", include_bytes!("../web/pages/processes.js")),
    ("/pages/image.js", include_bytes!("../web/pages/image.js")),
];

/// The same on a full system, without the pages that only a container has
/// (files, processes and the new image), and with its own overview.
#[cfg(feature = "system")]
#[rustfmt::skip]
pub static VIEW: &[File] = &[
    ("/index.html", include_bytes!("../web/index.html")),
    ("/app.js", include_bytes!("../web/app.js")),
    ("/api.js", include_bytes!("../web/api.js")),
    ("/host.js", include_bytes!("../web/host.js")),
    ("/kit/frame.js", include_bytes!("../web/kit/frame.js")),
    ("/kit/shell.js", include_bytes!("../web/kit/shell.js")),
    ("/pages/overview.js", include_bytes!("../web/system/overview.js")),
];

use std::collections::{BTreeMap, BTreeSet};

/// The module that starts the pages: it exports `start`.
const ENTRY: &str = "/app.js";

/// The module the joiner writes itself: `pages`, every file under `/pages/`
/// by its address without `.js`, as `{"/browse": exports of /pages/browse.js}`.
const PAGES: &str = "/pages.js";

/// One module, as the joiner understood it.
struct Module {
    /// Its code, without `import` and `export`.
    code: String,
    /// What it exports, in the order of the file.
    exports: Vec<String>,
    /// Which modules it takes names from.
    imports: Vec<Import>,
}

struct Import {
    /// The address, from `/`.
    target: String,
    line: usize,
    /// None for `* as name`: everything.
    names: Option<Vec<String>>,
}

/// The one document of the pages in a chat. Every module becomes a function
/// that returns its exports, in the order of who needs whom; the styles and the
/// script are inside, and the document names no address outside itself. A file
/// of the program's own ([`crate::Surface::files`]) replaces the library's of
/// the same address. Any form of `import` or `export` that these files do not
/// use, a circle, a dynamic `import()` or a name that is not exported is an
/// error that says which file and line.
pub fn document(surface: &crate::Surface) -> Result<String, String> {
    let mut files: BTreeMap<&str, &[u8]> = BTreeMap::new();
    for (path, bytes) in SHARED.iter().chain(VIEW).chain(surface.files) {
        files.insert(path, bytes);
    }
    let text = |path: &str| -> Result<&str, String> {
        let bytes = files
            .get(path)
            .ok_or_else(|| format!("{path}: there is no such file."))?;
        std::str::from_utf8(bytes).map_err(|error| format!("{path}: is not text: {error}"))
    };

    if files.contains_key(PAGES) {
        return Err(format!("{PAGES}: this address is the joiner's own."));
    }
    let mut modules: BTreeMap<String, Module> = BTreeMap::new();
    for path in files.keys().filter(|path| path.ends_with(".js")) {
        modules.insert(path.to_string(), transform(path, text(path)?, &files)?);
    }
    // The registry of the pages: every module under /pages/.
    let pages: Vec<&String> = modules
        .keys()
        .filter(|path| path.starts_with("/pages/"))
        .collect();
    let registry = Module {
        code: format!(
            "return {{ pages: {{ {} }} }};",
            pages
                .iter()
                .map(|path| format!(
                    "{}: __d[{}]",
                    quote(&path[..path.len() - 3].replacen("/pages", "", 1)),
                    quote(path)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        exports: vec!["pages".to_string()],
        imports: pages
            .iter()
            .map(|path| Import {
                target: path.to_string(),
                line: 0,
                names: None,
            })
            .collect(),
    };
    modules.insert(PAGES.to_string(), registry);

    let entry = modules
        .get(ENTRY)
        .ok_or_else(|| format!("{ENTRY}: there is no such file."))?;
    if !entry.exports.iter().any(|name| name == "start") {
        return Err(format!("{ENTRY}: must export `start`."));
    }

    // Who needs whom: depth first from the entry, dependencies first.
    let mut order: Vec<String> = Vec::new();
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut path_now: Vec<String> = Vec::new();
    visit(ENTRY, &modules, &mut done, &mut path_now, &mut order)?;

    // Every name taken from a module is one it exports.
    for path in &order {
        for import in &modules[path].imports {
            let Some(names) = &import.names else { continue };
            let target = &modules[&import.target];
            for name in names {
                if !target.exports.contains(name) {
                    return Err(format!(
                        "{path}:{}: `{name}` is not exported by {}.",
                        import.line, import.target
                    ));
                }
            }
        }
    }

    let mut script = String::from("(function(){\"use strict\";\nconst __d=Object.create(null);\n");
    for path in &order {
        let module = &modules[path];
        script.push_str(&format!(
            "__d[{}]=(function(){{\"use strict\";{}\nreturn {{{}}};\n}})();\n",
            quote(path),
            module.code,
            module.exports.join(",")
        ));
    }
    script.push_str(&format!("__d[{}].start();\n}})();\n", quote(ENTRY)));
    let lower = script.to_ascii_lowercase();
    if lower.contains("</script") || lower.contains("<!--") {
        return Err("a script holds `</script` or `<!--` outside text.".to_string());
    }

    let style = text("/style.css")?;
    if style.to_ascii_lowercase().contains("</style") {
        return Err("/style.css: holds `</style`.".to_string());
    }
    let page = text("/index.html")?;
    for marker in [MARK_STYLES, MARK_SCRIPTS] {
        if !page.contains(marker) {
            return Err(format!("/index.html: has no {marker} to put things at."));
        }
    }
    Ok(page
        .replacen(MARK_STYLES, &format!("<style>\n{style}\n</style>"), 1)
        .replacen(MARK_SCRIPTS, &format!("<script>\n{script}</script>"), 1))
}

const MARK_STYLES: &str = "<!--styles-->";
const MARK_SCRIPTS: &str = "<!--scripts-->";

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn visit(
    path: &str,
    modules: &BTreeMap<String, Module>,
    done: &mut BTreeSet<String>,
    now: &mut Vec<String>,
    order: &mut Vec<String>,
) -> Result<(), String> {
    if done.contains(path) {
        return Ok(());
    }
    now.push(path.to_string());
    for import in &modules[path].imports {
        if let Some(at) = now.iter().position(|one| *one == import.target) {
            let mut circle: Vec<&str> = now[at..].iter().map(String::as_str).collect();
            circle.push(&import.target);
            return Err(format!(
                "{path}:{}: a circle of imports: {}.",
                import.line,
                circle.join(" -> ")
            ));
        }
        visit(&import.target, modules, done, now, order)?;
    }
    now.pop();
    done.insert(path.to_string());
    order.push(path.to_string());
    Ok(())
}

/// The address `spec` names from the module at `from`.
fn resolve(from: &str, spec: &str) -> Result<String, String> {
    let mut parts: Vec<&str> = if spec.starts_with('/') {
        Vec::new()
    } else if spec.starts_with("./") || spec.starts_with("../") {
        let mut parts: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
        parts.pop();
        parts
    } else {
        return Err(format!("`{spec}` is not a path (it must begin with ./, ../ or /)"));
    };
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("`{spec}` leaves the folder of the pages"));
                }
            }
            other => parts.push(other),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some(c) if is_word(c) && !c.is_ascii_digit()) && chars.all(is_word)
}

/// `<!--` or `</script` at `i`: what must never stand in a script as it is.
fn dangerous(c: &[char], i: usize) -> bool {
    let at = |text: &str| {
        text.chars()
            .enumerate()
            .all(|(k, want)| c.get(i + 1 + k).is_some_and(|got| got.to_ascii_lowercase() == want))
    };
    c[i] == '<' && (at("!--") || at("/script"))
}

/// Words after which a `/` begins a pattern and does not divide.
const BEFORE_PATTERN: &[&str] = &[
    "return", "typeof", "case", "do", "else", "in", "of", "new", "delete", "void", "throw",
    "yield", "await", "instanceof",
];

enum Open {
    Brace,
    Paren,
    Bracket,
    Template,
}

/// Read one module: drop its comments, keep its text and line breaks, and
/// replace `import` and `export` by what runs in a function.
fn transform(path: &str, source: &str, files: &BTreeMap<&str, &[u8]>) -> Result<Module, String> {
    let c: Vec<char> = source.chars().collect();
    let n = c.len();
    let mut out = String::with_capacity(source.len());
    let mut exports: Vec<String> = Vec::new();
    let mut imports: Vec<Import> = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let mut in_template = false;
    let mut line = 1usize;
    let mut i = 0usize;
    // The last two characters that were no space or comment, and the word that
    // ends them, if one does.
    let mut prev: Option<char> = None;
    let mut prev2: Option<char> = None;
    let mut prev_word = String::new();
    // The line of an `export const` whose statement has not ended: a comma at
    // its top level would export more names than the joiner sees.
    let mut open_const: Option<usize> = None;
    let fail = |line: usize, message: String| -> String { format!("{path}:{line}: {message}") };

    macro_rules! significant {
        ($ch:expr) => {{
            prev2 = prev;
            prev = Some($ch);
            prev_word.clear();
        }};
    }

    // A backslash and what it escapes, inside text or a pattern.
    macro_rules! escape {
        () => {{
            out.push('\\');
            i += 1;
            if i < n {
                if dangerous(&c, i) {
                    out.pop();
                    out.push_str("\\x3C");
                } else {
                    out.push(c[i]);
                    if c[i] == '\n' {
                        line += 1;
                    }
                }
                i += 1;
            }
        }};
    }

    while i < n {
        let ch = c[i];
        if in_template {
            match ch {
                '\\' => escape!(),
                '`' => {
                    out.push('`');
                    i += 1;
                    in_template = false;
                    significant!('`');
                }
                '$' if c.get(i + 1) == Some(&'{') => {
                    out.push_str("${");
                    i += 2;
                    stack.push(Open::Template);
                    in_template = false;
                    significant!('{');
                }
                '<' if dangerous(&c, i) => {
                    out.push_str("\\x3C");
                    i += 1;
                }
                _ => {
                    if ch == '\n' {
                        line += 1;
                    }
                    out.push(ch);
                    i += 1;
                }
            }
            continue;
        }

        match ch {
            '\n' => {
                line += 1;
                out.push(ch);
                i += 1;
            }
            _ if ch.is_whitespace() => {
                out.push(ch);
                i += 1;
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < n && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                let begun = line;
                i += 2;
                loop {
                    if i + 1 >= n {
                        return Err(fail(begun, "a comment is never closed.".to_string()));
                    }
                    if c[i] == '*' && c[i + 1] == '/' {
                        i += 2;
                        break;
                    }
                    if c[i] == '\n' {
                        line += 1;
                        out.push('\n');
                    }
                    i += 1;
                }
                out.push(' ');
            }
            '"' | '\'' => {
                let begun = line;
                out.push(ch);
                i += 1;
                loop {
                    if i >= n || c[i] == '\n' {
                        return Err(fail(begun, "a string is never closed.".to_string()));
                    }
                    let d = c[i];
                    if d == '\\' {
                        escape!();
                    } else if d == ch {
                        out.push(d);
                        i += 1;
                        break;
                    } else if d == '<' && dangerous(&c, i) {
                        out.push_str("\\x3C");
                        i += 1;
                    } else {
                        out.push(d);
                        i += 1;
                    }
                }
                significant!(ch);
            }
            '`' => {
                out.push('`');
                i += 1;
                in_template = true;
            }
            '/' => {
                let pattern = match prev {
                    None => true,
                    Some(p) if "(,=:[!&|?{};+-*%<>~^".contains(p) => {
                        !((p == '+' || p == '-') && prev2 == Some(p))
                    }
                    Some(p) if is_word(p) => BEFORE_PATTERN.contains(&prev_word.as_str()),
                    _ => false,
                };
                if pattern {
                    let begun = line;
                    out.push('/');
                    i += 1;
                    let mut class = false;
                    loop {
                        if i >= n || c[i] == '\n' {
                            return Err(fail(begun, "a pattern is never closed.".to_string()));
                        }
                        let d = c[i];
                        if d == '\\' {
                            escape!();
                            continue;
                        }
                        if d == '[' {
                            class = true;
                        } else if d == ']' {
                            class = false;
                        } else if d == '/' && !class {
                            out.push('/');
                            i += 1;
                            break;
                        }
                        if d == '<' && dangerous(&c, i) {
                            out.push_str("\\x3C");
                        } else {
                            out.push(d);
                        }
                        i += 1;
                    }
                    while i < n && c[i].is_ascii_alphabetic() {
                        out.push(c[i]);
                        i += 1;
                    }
                    significant!('0');
                } else {
                    out.push('/');
                    i += 1;
                    significant!('/');
                }
            }
            '{' | '(' | '[' => {
                stack.push(match ch {
                    '{' => Open::Brace,
                    '(' => Open::Paren,
                    _ => Open::Bracket,
                });
                out.push(ch);
                i += 1;
                significant!(ch);
            }
            '}' | ')' | ']' => {
                let top = stack.pop();
                let matched = matches!(
                    (&top, ch),
                    (Some(Open::Brace), '}')
                        | (Some(Open::Template), '}')
                        | (Some(Open::Paren), ')')
                        | (Some(Open::Bracket), ']')
                );
                if !matched {
                    return Err(fail(line, format!("`{ch}` does not close anything.")));
                }
                out.push(ch);
                i += 1;
                if matches!(top, Some(Open::Template)) {
                    in_template = true;
                }
                significant!(ch);
            }
            '<' if dangerous(&c, i) => {
                return Err(fail(
                    line,
                    "`<!--` or `</script` stands in the code outside text; write it as text with `\\x3C`."
                        .to_string(),
                ));
            }
            _ if is_word(ch) => {
                let begun = i;
                while i < n && is_word(c[i]) {
                    i += 1;
                }
                let word: String = c[begun..i].iter().collect();
                if stack.is_empty() && (begun == 0 || c[begun - 1] == '\n') && word != "export" {
                    open_const = None;
                }
                let after_dot = prev == Some('.');
                let next_sig = c[i..].iter().find(|x| !x.is_whitespace()).copied();
                if !after_dot && (word == "import" || word == "export") {
                    if word == "import" && matches!(next_sig, Some('(') | Some('.')) {
                        return Err(fail(
                            line,
                            "a dynamic `import()` or `import.meta` is not supported; import at the top of the file."
                                .to_string(),
                        ));
                    }
                    let first_on_line = c[..begun]
                        .iter()
                        .rev()
                        .take_while(|x| **x != '\n')
                        .all(|x| x.is_whitespace());
                    if next_sig == Some(':') && !stack.is_empty() {
                        // A name of an object.
                    } else if !stack.is_empty() {
                        return Err(fail(line, format!("`{word}` stands inside a block.")));
                    } else if !first_on_line {
                        return Err(fail(
                            line,
                            format!("`{word}` must begin a line of its own."),
                        ));
                    } else if word == "import" {
                        let mut end = i;
                        while end < n && c[end] != ';' {
                            end += 1;
                        }
                        if end >= n {
                            return Err(fail(line, "the import has no `;` at its end.".to_string()));
                        }
                        let statement: String = c[i..end].iter().collect();
                        let lines = c[begun..=end].iter().filter(|x| **x == '\n').count();
                        let (code, import, _) = read_import(path, line, &statement, files)?;
                        out.push_str(&code);
                        out.push_str(&"\n".repeat(lines));
                        imports.push(import);
                        line += lines;
                        i = end + 1;
                        significant!(';');
                        continue;
                    } else {
                        // export
                        let mut at = i;
                        let mut lines = 0;
                        while at < n && c[at].is_whitespace() {
                            if c[at] == '\n' {
                                lines += 1;
                            }
                            at += 1;
                        }
                        let rest: String = c[at..].iter().take(80).collect();
                        let keyword: String = rest.chars().take_while(|x| is_word(*x)).collect();
                        match keyword.as_str() {
                            "function" | "async" | "class" | "const" => {
                                let mut look = rest.as_str();
                                if keyword == "async" {
                                    look = look["async".len()..].trim_start();
                                    if !look.starts_with("function") {
                                        return Err(fail(line, "`export async` must be followed by `function`.".to_string()));
                                    }
                                }
                                let mut tail = if keyword == "const" || keyword == "class" {
                                    &look[keyword.len()..]
                                } else {
                                    &look["function".len()..]
                                }
                                .trim_start();
                                if let Some(stripped) = tail.strip_prefix('*') {
                                    tail = stripped.trim_start();
                                }
                                let name: String = tail.chars().take_while(|x| is_word(*x)).collect();
                                if !is_name(&name) {
                                    return Err(fail(
                                        line,
                                        format!("`export {keyword}` must be followed by a plain name."),
                                    ));
                                }
                                if exports.contains(&name) {
                                    return Err(fail(line, format!("`{name}` is exported twice.")));
                                }
                                exports.push(name);
                                if keyword == "const" {
                                    open_const = Some(line + lines);
                                }
                                // `export ` goes; the declaration stays.
                                line += lines;
                                i = at;
                                continue;
                            }
                            "let" | "var" => {
                                return Err(fail(
                                    line,
                                    format!("`export {keyword}` is not supported: use `const`, or a function that reads it."),
                                ));
                            }
                            _ if c.get(at) == Some(&'{') => {
                                let mut end = at;
                                while end < n && c[end] != ';' {
                                    end += 1;
                                }
                                if end >= n {
                                    return Err(fail(line, "the export has no `;` at its end.".to_string()));
                                }
                                let statement: String = c[at..end].iter().collect();
                                let count = c[begun..=end].iter().filter(|x| **x == '\n').count();
                                let (code, import, locals) = read_import(path, line, &statement, files)?;
                                for name in locals {
                                    if exports.contains(&name) {
                                        return Err(fail(line, format!("`{name}` is exported twice.")));
                                    }
                                    exports.push(name);
                                }
                                out.push_str(&code);
                                out.push_str(&"\n".repeat(count));
                                imports.push(import);
                                line += count;
                                i = end + 1;
                                significant!(';');
                                continue;
                            }
                            _ => {
                                return Err(fail(
                                    line,
                                    "this form of `export` is not supported (only functions, classes, constants and `export { a } from`)."
                                        .to_string(),
                                ));
                            }
                        }
                    }
                }
                out.push_str(&word);
                prev2 = prev;
                prev = word.chars().last();
                prev_word = if word.starts_with(|x: char| x.is_ascii_digit()) {
                    "0".to_string()
                } else {
                    word
                };
            }
            _ => {
                if stack.is_empty() {
                    if ch == ';' {
                        open_const = None;
                    } else if ch == ',' {
                        if let Some(at) = open_const {
                            return Err(fail(
                                at,
                                "`export const` with several names (a comma) is not supported: write one `export const` for each."
                                    .to_string(),
                            ));
                        }
                    }
                }
                out.push(ch);
                i += 1;
                significant!(ch);
            }
        }
    }
    if in_template || !stack.is_empty() {
        return Err(fail(line, "a bracket or a template is never closed.".to_string()));
    }
    Ok(Module {
        code: out,
        exports,
        imports,
    })
}

/// `{ a, b as c } from "x"` or `* as name from "x"`, after `import` (or
/// `export`, for the first form): what runs instead, and what it takes.
/// For `{ a as b }` the module's name is `a` and the name here `b`; the third
/// answer is the names here.
fn read_import(
    path: &str,
    line: usize,
    statement: &str,
    files: &BTreeMap<&str, &[u8]>,
) -> Result<(String, Import, Vec<String>), String> {
    let fail = |message: &str| format!("{path}:{line}: {message}");
    let text = statement.trim();
    let (head, source) = text
        .rsplit_once(" from ")
        .or_else(|| text.rsplit_once("}from "))
        .ok_or_else(|| fail("this form of `import` is not supported (only `{ a, b as c } from` and `* as name from`)."))?;
    let source = source.trim();
    let spec = source
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            source
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .filter(|spec| !spec.contains(['"', '\'', '\\']))
        .ok_or_else(|| fail("the path after `from` must be one plain string."))?;
    let target = resolve(path, spec).map_err(|why| fail(&why))?;
    if target != PAGES && !files.contains_key(target.as_str()) {
        return Err(fail(&format!("{target} does not exist.")));
    }
    let head = head.trim().trim_end_matches('}');
    let address = quote(&target);
    if let Some(name) = head.strip_prefix('*') {
        let name = name
            .trim()
            .strip_prefix("as")
            .map(str::trim)
            .filter(|name| is_name(name))
            .ok_or_else(|| fail("write `* as name from \"path\"`."))?;
        return Ok((
            format!("const {name} = __d[{address}];"),
            Import {
                target,
                line,
                names: None,
            },
            vec![name.to_string()],
        ));
    }
    let list = head
        .strip_prefix('{')
        .ok_or_else(|| fail("this form of `import` is not supported (only `{ a, b as c } from` and `* as name from`)."))?;
    let mut taken = Vec::new();
    let mut locals = Vec::new();
    let mut parts = Vec::new();
    for item in list.split(',').map(str::trim).filter(|item| !item.is_empty()) {
        let (from, to) = match item.split_once(" as ") {
            Some((from, to)) => (from.trim(), to.trim()),
            None => (item, item),
        };
        if !is_name(from) || !is_name(to) {
            return Err(fail(&format!("`{item}` is not a plain name.")));
        }
        taken.push(from.to_string());
        locals.push(to.to_string());
        parts.push(if from == to {
            from.to_string()
        } else {
            format!("{from}: {to}")
        });
    }
    let names = taken;
    Ok((
        format!("const {{ {} }} = __d[{address}];", parts.join(", ")),
        Import {
            target,
            line,
            names: Some(names),
        },
        locals,
    ))
}
