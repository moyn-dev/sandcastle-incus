//! Inertia v3's `<Deferred>` throws "`<Deferred>` requires a `fallback` prop" when the fallback is
//! falsy, and the throw blanks the whole page: v0.69.0's job page rendered empty for every job
//! (#472). TypeScript accepts `fallback={null}`, so this test is the check.

use std::path::Path;

fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("the frontend sources") {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "tsx") {
            let text = std::fs::read_to_string(&path).expect("a source file");
            found.push((path.display().to_string(), text));
        }
    }
}

#[test]
fn every_deferred_has_a_truthy_fallback() {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/js"), &mut files);

    let mut bad = Vec::new();
    for (path, text) in &files {
        for (start, _) in text.match_indices("<Deferred") {
            let tag = &text[start..text[start..].find('>').map_or(text.len(), |end| start + end)];
            let fallback = tag.split("fallback=").nth(1).map(str::trim_start);
            let ok = match fallback {
                Some(value) => !["{null}", "{undefined}", "{false}", "{''}", "{\"\"}", "{0}"]
                    .iter()
                    .any(|falsy| value.starts_with(falsy)),
                None => false,
            };
            if !ok {
                bad.push(format!("{path}: {tag}"));
            }
        }
    }

    assert!(
        bad.is_empty(),
        "<Deferred> needs a truthy fallback, such as fallback={{<></>}}:\n{}",
        bad.join("\n")
    );
}
