//! Failed updates (#576, part 5): a tool a Launch tried to move that stayed at its old version, and
//! why, read from the Launch's stored (already redacted) log lines. Only the shapes `box.sh` prints
//! for a tool are read; every other `!!` line is no failed update.

use serde::{Deserialize, Serialize};

use super::sources;

/// What `box.sh` prints for the version a tool keeps when it is not on the Box.
const NOT_ON_BOX: &str = "none, it is not on this Box";

/// A tool that stayed where it was in a Launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedUpdate {
    /// mise's name, such as `codex` or `npm:t3`.
    pub tool: String,
    /// The version the Launch wanted; `None` when no release was known.
    pub wanted: Option<String>,
    /// Why it stayed, in `box.sh`'s words.
    pub why: String,
    /// The version the Box kept; `None` when the tool is not on the Box.
    pub keeps: Option<String>,
}

/// Each failed update the lines name, in order, each tool once (its last line wins: a Launch that
/// runs again from its start prints the step again).
pub fn of_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<FailedUpdate> {
    let mut found: Vec<FailedUpdate> = Vec::new();
    for failed in lines.into_iter().filter_map(parse) {
        found.retain(|earlier| earlier.tool != failed.tool);
        found.push(failed);
    }
    found
}

/// One line: `!! <tool>: <want> <what>; keeps <have>` (`tool_move` and the line check),
/// `!! <tool>: no release known (<why>); keeps <have>`, or T3's failed move,
/// `!! T3 <new> did not answer (<why>): back on T3 <old>, with its threads as before the update`.
pub fn parse(line: &str) -> Option<FailedUpdate> {
    let line = line.trim_end().strip_prefix("!! ")?;
    if let Some(t3) = line.strip_prefix("T3 ") {
        let (new, rest) = t3.split_once(' ')?;
        let (why, old) = rest.split_once(": back on T3 ")?;
        let old = old.split_once(',').map_or(old, |(old, _)| old);
        return (why.starts_with("did not answer") && is_version(new) && is_version(old)).then(|| FailedUpdate {
            tool: sources::T3_MISE.to_owned(),
            wanted: Some(new.to_owned()),
            why: why.to_owned(),
            keeps: Some(old.to_owned()),
        });
    }
    let (tool, rest) = line.split_once(": ")?;
    if !sources::tools().iter().any(|known| known.mise == tool) {
        return None;
    }
    let (what, keeps) = rest.rsplit_once("; keeps ")?;
    let keeps = (keeps != NOT_ON_BOX).then(|| keeps.to_owned());
    let (wanted, why) = match what.strip_prefix("no release known (") {
        Some(why) => (None, format!("no release known ({why}")),
        None => {
            let (wanted, why) = what.split_once(' ')?;
            if !is_version(wanted) {
                return None;
            }
            (Some(wanted.to_owned()), why.to_owned())
        }
    };
    Some(FailedUpdate {
        tool: tool.to_owned(),
        wanted,
        why,
        keeps,
    })
}

fn is_version(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 64
        && word.starts_with(|c: char| c.is_ascii_digit())
        && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(tool: &str, wanted: Option<&str>, why: &str, keeps: Option<&str>) -> FailedUpdate {
        FailedUpdate {
            tool: tool.into(),
            wanted: wanted.map(Into::into),
            why: why.into(),
            keeps: keeps.map(Into::into),
        }
    }

    #[test]
    fn the_shapes_box_sh_prints_for_a_tool_are_failed_updates() {
        assert_eq!(
            parse("!! codex: 0.180.0 did not install: error: download failed; keeps 0.174.0"),
            Some(failed(
                "codex",
                Some("0.180.0"),
                "did not install: error: download failed",
                Some("0.174.0")
            ))
        );
        assert_eq!(
            parse("!! aqua:herdrdev/herdr: 0.5.1 does not answer --version; keeps none, it is not on this Box"),
            Some(failed(
                "aqua:herdrdev/herdr",
                Some("0.5.1"),
                "does not answer --version",
                None
            ))
        );
        assert_eq!(
            parse("!! node: 25.0.0 is not of the line 24 of box/mise.toml; keeps 24.24.0"),
            Some(failed(
                "node",
                Some("25.0.0"),
                "is not of the line 24 of box/mise.toml",
                Some("24.24.0")
            ))
        );
        assert_eq!(
            parse("!! gh: no release known (the Kitchen's table of releases does not name it); keeps 2.83.2"),
            Some(failed(
                "gh",
                None,
                "no release known (the Kitchen's table of releases does not name it)",
                Some("2.83.2")
            ))
        );
        assert_eq!(
            parse(
                "!! T3 0.1.17 did not answer (exit 1 after 90 s): back on T3 0.1.15, with its threads as before the update"
            ),
            Some(failed(
                "npm:t3",
                Some("0.1.17"),
                "did not answer (exit 1 after 90 s)",
                Some("0.1.15")
            ))
        );
    }

    #[test]
    fn other_warnings_are_no_failed_updates() {
        for line in [
            "!! the tool bundle 2026.12.20 did not install (above): mise installs the tools",
            "!! mise could not install every tool config.toml names (above)",
            "!! missing on this box: herdr. The Launch goes on; the next Launch installs them again",
            "!! T3 0.1.17 has no runtime in ~/.t3/runtime/versions yet: its first start downloads it, the next Launch sets it up",
            "!! pstack: 1.2.0 did not install; keeps 1.1.0",
            "-- tools: codex 0.180.0",
            "codex: 0.180.0 did not install; keeps 0.174.0",
            "!! codex: did not install; keeps 0.174.0",
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    #[test]
    fn a_tool_named_twice_keeps_its_last_line() {
        let lines = [
            "== 4. box",
            "!! codex: 0.180.0 did not install: timeout; keeps 0.174.0",
            "!! gh: no release known (none); keeps 2.83.2",
            "!! codex: 0.180.0 did not install: checksum; keeps 0.174.0",
        ];
        let found = of_lines(lines);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].tool, "gh");
        assert_eq!(found[1].why, "did not install: checksum");
    }
}
