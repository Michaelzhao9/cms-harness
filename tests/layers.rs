//! The kernel does not name the web layer. Only the HTTP front may: `web/` itself, the REST router (`api.rs`), the
//! listener (`serve.rs`) and `main.rs`.
use std::path::Path;

fn walk(dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = path.strip_prefix("src").unwrap().to_string_lossy().to_string();
        if path.is_dir() {
            if name != "web" {
                walk(&path, found);
            }
        } else if name.ends_with(".rs") && !["api.rs", "serve.rs", "main.rs"].contains(&name.as_str()) {
            let text = std::fs::read_to_string(&path).unwrap();
            found.extend(text.lines().enumerate().filter(|(_, l)| !l.trim_start().starts_with("//") && l.contains("crate::web::")).map(|(n, l)| format!("{name}:{}: {}", n + 1, l.trim())));
        }
    }
}

#[test]
fn the_kernel_names_nothing_of_the_web_layer() {
    let mut found = vec![];
    walk(Path::new("src"), &mut found);
    assert!(found.is_empty(), "the kernel reaches into the web layer:\n{}", found.join("\n"));
}
