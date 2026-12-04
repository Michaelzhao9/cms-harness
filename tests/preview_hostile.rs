//! The preview script shares its window with the page's own scripts, which can replace every built-in once they
//! run. These hold preview.js to the rules it states at its "what a page script cannot change" mark: none of its
//! functions is given to anything a page can replace, its state is out of reach of the prototypes, and the channel
//! to the admin never passes through what a page replaced.

const PREVIEW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/web/preview.js");
const MARK: &str = "// ---- what a page script cannot change";

/// What hands a function, a list or an object of the script's own to something a page can replace. A string's
/// own functions (slice, includes, indexOf, split) are left to the reader: the shapes here cannot tell a string
/// from a list.
const HANDED: &[&str] = &[
    ".map(", ".forEach(", ".filter(", ".find(", ".findIndex(", ".findLast(", ".some(", ".every(", ".sort(", ".reduce(", ".flatMap(", ".flat(",
    ".push(", ".pop(", ".shift(", ".unshift(", ".splice(", ".concat(", ".reverse(", ".join(", ".fill(",
    ".then(", ".catch(", ".finally(", ".call(", ".apply(", ".bind(",
    ".has(", ".get(", ".set(", ".delete(", ".add(", ".keys(", ".values(", ".entries(", ".toString(", ".valueOf(",
    "Array.from", "...", "JSON.", "new Set(", "new Promise", "Promise.all", "Promise.resolve", "async ", "await ",
];

/// A line as code: without a comment that is the whole line, a trailing ` // ` comment, or a `/* … */` in it.
fn code(line: &str) -> String {
    if line.trim_start().starts_with("//") {
        return String::new();
    }
    let mut out = line.split(" // ").next().unwrap_or("").to_string();
    while let (Some(a), Some(b)) = (out.find("/*"), out.find("*/")) {
        if b < a {
            break;
        }
        out.replace_range(a..b + 2, "");
    }
    out
}

fn word_at(text: &str, at: usize, word: &str) -> bool {
    text[at..].starts_with(word) && !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The shapes of one line of code that break the rules.
fn shapes(line: &str) -> Vec<String> {
    let mut found: Vec<String> = HANDED.iter().filter(|s| line.contains(*s)).map(|s| s.to_string()).collect();
    // new Map(…) with something in it calls the map's own `set`, looked up where a page can replace it.
    if line.match_indices("new Map(").any(|(i, _)| !line[i + 8..].starts_with(')')) {
        found.push("new Map(…)".into());
    }
    // for (const x of …), for (let [a, b] of …): the list's iterator.
    for (i, _) in line.match_indices("for (") {
        let head = &line[i..line[i..].find(')').map_or(line.len(), |e| i + e)];
        if head.contains(" of ") {
            found.push("for…of".into());
        }
    }
    // const [a, b] = …: the iterator too.
    for word in ["const", "let", "var"] {
        if line.match_indices(word).any(|(i, _)| word_at(line, i, word) && line[i + word.len()..].trim_start().starts_with('[')) {
            found.push(format!("{word} […] ="));
        }
    }
    // ([a, b]) => …: a parameter taken apart as a list.
    for (i, _) in line.match_indices("([") {
        let rest = &line[i + 2..];
        let Some(close) = rest.find(']') else { continue };
        if !rest[..close].chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == ',' || c == ' ') {
            continue;
        }
        let after = &rest[close + 1..];
        let params_end = after.find(')');
        if params_end.is_some_and(|e| after[e + 1..].trim_start().starts_with("=>")) {
            found.push("([…]) =>".into());
        }
    }
    found
}

fn breaks(source: &str) -> Vec<String> {
    let Some(start) = source.find(MARK) else {
        return vec![format!("the mark `{MARK}` is gone: the rules are no longer stated where the script begins")];
    };
    let first = source[..start].lines().count();
    source[start..]
        .lines()
        .enumerate()
        .flat_map(|(n, line)| shapes(&code(line)).into_iter().map(move |s| format!("preview.js:{}: {s}: {}", first + n, line.trim())))
        .collect()
}

#[test]
fn the_shapes_are_found() {
    let found = |line: &str| shapes(&code(line));
    assert_eq!(found("const kids = Array.from(el.children).filter((c) => c);"), [".filter(", "Array.from"].map(String::from));
    assert_eq!(found("for (const [el, m] of rings) {"), ["for…of", "const […] ="]);
    assert_eq!(found("const [x, y] = getT(sel);"), ["const […] ="]);
    assert_eq!(found("list.sort(([a], [b]) => a - b)"), [".sort(", "([…]) =>"].map(String::from));
    assert_eq!(found("send({ ...where(), type });"), ["..."]);
    assert_eq!(found("const m = new Map(old);"), ["new Map(…)"]);
    assert!(found("const rings = new Map();").is_empty());
    assert!(found("apply(upPost, up, [msg, ORIGIN, seq([port])]);").is_empty());
    assert!(found("// a comment that says list.map(fn)").is_empty());
    assert!(found("each(list, (el) => x); // not .map(").is_empty());
    assert!(found("for (let i = 0; i < n; i++) { const k = splitKey(key); }").is_empty());
    assert!(found("for (const key in looks) {").is_empty());
}

#[test]
fn preview_js_hands_a_page_script_nothing_of_its_own() {
    let path = std::env::var("PREVIEW").unwrap_or_else(|_| PREVIEW.into());
    let source = std::fs::read_to_string(&path).unwrap();
    let broken = breaks(&source);
    assert!(broken.is_empty(), "{} lines of {path} break its rules:\n{}", broken.len(), broken.join("\n"));
}

/// One line of how the browser check went, for a gate to find: "RAN in Chrome <version>: <test>" or
/// "SKIPPED: <test>: <why>". Written past the test harness's capture, so it shows in a run that passed too.
fn tell(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// The same script against a page script that replaces what it can, in headless Chrome: see the fixture's head.
#[test]
fn a_hostile_page_script_gets_nothing_and_forges_nothing_in_a_browser() {
    const TEST: &str = "a_hostile_page_script_gets_nothing_and_forges_nothing_in_a_browser";
    let node = std::process::Command::new("node").arg("--version").output().ok().filter(|o| o.status.success());
    let major: u32 = node.and_then(|o| String::from_utf8_lossy(&o.stdout).trim().trim_start_matches('v').split('.').next()?.parse().ok()).unwrap_or(0);
    if major < 22 {
        return tell(&format!("SKIPPED: {TEST}: no `node` 22 or later on this machine."));
    }
    let run = std::process::Command::new("node").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/preview/hostile.mjs")).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    if run.status.code() == Some(2) {
        return tell(&format!("SKIPPED: {TEST}: no Chrome on this machine ({}).", said.trim()));
    }
    assert!(run.status.success(), "{said}");
    let ran = said.lines().find(|l| l.starts_with("RAN in Chrome ")).unwrap_or_else(|| panic!("the run said no version:\n{said}"));
    tell(&format!("{ran}: {TEST}"));
}
