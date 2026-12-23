//! A unified diff of two texts, by lines, for a skill or instruction file a Launch replaces.

const CONTEXT: usize = 3;
/// Longer files are only counted: the table the diff needs grows with the product of both.
const MAX_LINES: usize = 2_000;

/// The lines that differ, with three lines of context, as `diff -u` writes hunks. `None` when
/// either text is too long to compare here.
pub fn unified(old: &str, new: &str) -> Option<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        return None;
    }
    let ops = script(&a, &b);
    let changed: Vec<usize> = (0..ops.len()).filter(|&at| !matches!(ops[at], Op::Same(_))).collect();
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for &at in &changed {
        match hunks.last_mut() {
            Some((_, last)) if at - *last <= CONTEXT * 2 + 1 => *last = at,
            _ => hunks.push((at, at)),
        }
    }
    let mut out = String::new();
    for (first, last) in hunks {
        let start = first.saturating_sub(CONTEXT);
        let end = (last + CONTEXT + 1).min(ops.len());
        let before = &ops[..start];
        let old_start = before.iter().filter(|op| !matches!(op, Op::Added(_))).count();
        let new_start = before.iter().filter(|op| !matches!(op, Op::Removed(_))).count();
        let hunk = &ops[start..end];
        let old_count = hunk.iter().filter(|op| !matches!(op, Op::Added(_))).count();
        let new_count = hunk.iter().filter(|op| !matches!(op, Op::Removed(_))).count();
        let line = |start: usize, count: usize| if count == 0 { start } else { start + 1 };
        out.push_str(&format!(
            "@@ -{},{old_count} +{},{new_count} @@\n",
            line(old_start, old_count),
            line(new_start, new_count)
        ));
        for op in hunk {
            let (mark, text) = match op {
                Op::Same(text) => (' ', text),
                Op::Removed(text) => ('-', text),
                Op::Added(text) => ('+', text),
            };
            out.push(mark);
            out.push_str(text);
            out.push('\n');
        }
    }
    Some(out)
}

enum Op<'a> {
    Same(&'a str),
    Removed(&'a str),
    Added(&'a str),
}

/// The edit script of a longest common subsequence.
fn script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Op<'a>> {
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if a[i] == b[j] {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::with_capacity(n + m);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(Op::Same(a[i]));
            i += 1;
            j += 1;
        } else if lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            ops.push(Op::Removed(a[i]));
            i += 1;
        } else {
            ops.push(Op::Added(b[j]));
            j += 1;
        }
    }
    ops.extend(a[i..].iter().map(|line| Op::Removed(line)));
    ops.extend(b[j..].iter().map(|line| Op::Added(line)));
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_line_is_one_hunk_with_its_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nd\nE\nf\ng\nh\n";
        assert_eq!(
            unified(old, new).unwrap(),
            "@@ -2,7 +2,7 @@\n b\n c\n d\n-e\n+E\n f\n g\n h\n"
        );
    }

    #[test]
    fn far_apart_changes_are_two_hunks_and_equal_texts_none() {
        let lines = |change: fn(usize) -> Option<&'static str>| -> String {
            (0..30)
                .map(|n| format!("{}\n", change(n).map_or(n.to_string(), str::to_owned)))
                .collect()
        };
        let old = lines(|_| None);
        let new = lines(|n| match n {
            2 => Some("two"),
            25 => Some("twenty-five"),
            _ => None,
        });
        let diff = unified(&old, &new).unwrap();
        assert_eq!(diff.matches("@@ -").count(), 2, "{diff}");
        assert!(diff.contains("-25\n+twenty-five\n"));
        assert_eq!(unified(&old, &old).unwrap(), "");
    }

    #[test]
    fn an_added_file_is_all_additions() {
        assert_eq!(unified("", "x\ny\n").unwrap(), "@@ -0,0 +1,2 @@\n+x\n+y\n");
    }
}
