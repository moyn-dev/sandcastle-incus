//! What a session's calls are counted under, for the calls that fail most.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::shell;
use super::tools::{is_shell, mcp_tool};

/// How often a call was made and failed, under its [`call_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallCount {
    pub name: String,
    pub calls: i64,
    pub failures: i64,
}

/// The counts with one entry a name, by name.
pub fn merged(counts: impl IntoIterator<Item = CallCount>) -> Vec<CallCount> {
    let mut by_name: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for count in counts {
        let sum = by_name.entry(count.name).or_default();
        sum.0 += count.calls;
        sum.1 += count.failures;
    }

    by_name
        .into_iter()
        .map(|(name, (calls, failures))| CallCount { name, calls, failures })
        .collect()
}

/// The name of a call that none of the tables below knows.
const OTHER: &str = "other";

/// The name of a call of a tool that the agent does not have. The model made the tool's own name up,
/// so it is not kept.
pub const UNKNOWN_TOOL: &str = "unknown tool";

/// Whether a call failed because there is no such tool, in the words of Claude Code or Codex.
pub fn is_unknown_tool(error: &str) -> bool {
    static SAID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:<tool_use_error>)?\s*(?:Error: )?(?:No such tool available: |unsupported call: )").unwrap()
    });

    SAID.is_match(error)
}

/// Programs without a subcommand that is worth a name.
const PROGRAMS: &str = " actionlint aider ansible-playbook apply_patch at awk aws az base64 basename bash bat bats biome black bzip2 cat chmod chown clang clear cmake cmp code codex column comm cp crontab ctest curl cut cypress date dd df diff dig dirname du egrep emacs env eslint expect expr eza fd fgrep file find flake8 fold gawk gcc gcloud getent gofmt golangci-lint goreleaser gpg grep groups gunzip gzip hadolint head herdr host hostname hyperfine id iconv ifconfig install ip isort java javac jest jobs journalctl jq kill killall less ln locate logger ls lsof lua make man md5sum mkfifo mktemp mocha more mount mv mypy mysql mysqldump nano nc netstat nice nl nohup nproc nslookup openssl od op oxlint paste patch perl pest pgrep php-fpm phpunit pidof ping pkill playwright pre-commit prettier printenv printf ps psql pwd pylint pyright pytest python python3 pwsh rclone read readlink realpath redis-cli rename rev rg rm rmdir rspec rsync ruby ruff rustc rustfmt rustup scp script sed seq sftp sh sha256sum shasum shellcheck shfmt shuf sleep socat sort split sqlite3 ss ssh ssh-add ssh-keygen stat strace strings stylelint su sync sysctl tac tail tar tee test time timeout tmux top touch tox tr tree truncate ts-node tsc tsx type umount uname unzip uptime uuidgen vi vim vite vitest vp wait watch watchexec wc wget which whoami xargs xxd yamllint yes yq zip zsh zstd [ [[ claude agy t3 node cargo-nextest ";

/// Commands that only prepare the one after them.
const PREPARES: &str = " cd export set source . pushd popd mkdir echo true : unset ulimit umask ";

/// Programs whose subcommand says what they do: the flags before it that take a value, and the
/// subcommands a name may have, of one word or two.
const COMMANDS: &[(&str, &[&str], &str)] = &[
    ("apt", &[], "install|update|upgrade|remove|list|search|show"),
    ("apt-get", &[], "install|update|upgrade|remove|download|source"),
    ("brew", &[], "install|update|upgrade|uninstall|list|info|tap|services"),
    ("bun", &["--cwd"], "add|build|install|remove|run|test|update"),
    ("bundle", &[], "add|check|install|update"),
    (
        "cargo",
        &["-C", "--manifest-path", "--color"],
        "add|audit|bench|build|check|clean|clippy|deny|doc|fetch|fix|fmt|install|metadata|nextest|nextest run|publish|remove|run|search|test|tree|update",
    ),
    (
        "composer",
        &["-d"],
        "dump-autoload|install|remove|require|run|run-script|test|update|validate",
    ),
    ("deno", &[], "cache|check|fmt|install|lint|run|task|test"),
    (
        "docker",
        &["-H", "--context"],
        "build|buildx build|compose build|compose config|compose down|compose exec|compose logs|compose ps|compose pull|compose restart|compose run|compose stop|compose up|container|cp|exec|images|inspect|load|login|logs|network|ps|pull|push|restart|rm|rmi|run|save|start|stop|system|tag|volume",
    ),
    (
        "docker-compose",
        &["-f", "-p"],
        "build|down|exec|logs|ps|pull|restart|run|stop|up",
    ),
    ("dotnet", &[], "add|build|clean|format|publish|restore|run|test"),
    (
        "gh",
        &["-R", "--repo"],
        "api|auth login|auth status|auth token|browse|issue close|issue comment|issue create|issue edit|issue list|issue view|label create|label list|pr checkout|pr checks|pr close|pr comment|pr create|pr diff|pr edit|pr list|pr merge|pr ready|pr reopen|pr review|pr status|pr view|release create|release download|release list|release view|repo clone|repo create|repo view|run cancel|run download|run list|run rerun|run view|run watch|search|secret list|secret set|workflow list|workflow run|workflow view",
    ),
    (
        "git",
        &["-C", "-c", "--git-dir", "--work-tree"],
        "add|am|apply|archive|bisect|blame|branch|checkout|cherry|cherry-pick|clean|clone|commit|config|describe|diff|fetch|for-each-ref|format-patch|fsck|gc|grep|init|log|ls-files|ls-remote|ls-tree|merge|merge-base|merge-tree|mv|notes|pull|push|range-diff|rebase|reflog|remote|reset|restore|rev-list|rev-parse|revert|rm|shortlog|show|show-ref|sparse-checkout|stash|status|submodule|switch|symbolic-ref|tag|update-index|update-ref|worktree",
    ),
    ("glab", &["-R", "--repo"], "ci|issue|mr"),
    (
        "go",
        &["-C"],
        "build|clean|doc|env|fmt|generate|get|install|list|mod|mod download|mod tidy|mod vendor|run|test|tool|version|vet|work",
    ),
    ("gradle", &["-p"], "build|check|clean|test"),
    ("gradlew", &["-p"], "build|check|clean|test"),
    (
        "helm",
        &["-n", "--namespace"],
        "install|lint|list|repo|template|uninstall|upgrade",
    ),
    (
        "incus",
        &["--project"],
        "config|copy|create|delete|exec|file|image|info|launch|list|network|profile|project|publish|restart|snapshot|start|stop|storage",
    ),
    ("just", &["-f", "-d"], ""),
    (
        "kubectl",
        &["-n", "--namespace", "--context"],
        "apply|create|delete|describe|edit|exec|get|logs|patch|port-forward|rollout|scale|top|wait",
    ),
    ("laravel", &[], "list|migrate|new|route:list|test"),
    ("make", &["-C", "-f", "-j"], ""),
    (
        "mise",
        &["-C", "--cd"],
        "current|exec|install|list|ls|r|run|tasks|trust|upgrade|use|which",
    ),
    ("mix", &[], "compile|deps|format|test"),
    ("mvn", &["-f", "-pl"], "clean|compile|install|package|test|verify"),
    ("mvnw", &["-f", "-pl"], "clean|compile|install|package|test|verify"),
    (
        "npm",
        &["--prefix", "-C", "-w", "--workspace"],
        "audit|ci|exec|install|i|ls|outdated|pack|publish|run|run-script|start|test|uninstall|update|version|view",
    ),
    (
        "php",
        &[],
        "artisan|artisan migrate|artisan make|artisan route:list|artisan test|artisan tinker|artisan serve",
    ),
    ("pip", &[], "freeze|install|list|show|uninstall"),
    ("pip3", &[], "freeze|install|list|show|uninstall"),
    (
        "pnpm",
        &["-C", "--dir", "--filter", "-F"],
        "add|audit|build|dlx|exec|i|install|lint|remove|run|test|update",
    ),
    ("podman", &[], "build|exec|images|logs|ps|pull|push|rm|run|start|stop"),
    ("poetry", &[], "add|build|check|install|lock|run|update"),
    ("rails", &[], "console|db:migrate|generate|routes|server|test"),
    (
        "sc",
        &[],
        "admin|box|connect|create|delete|host|image|kitchen|list|login|ls|port|project|start|stats|status|stop|tunnel|update",
    ),
    (
        "sc-adm",
        &[],
        "auth-app|install|kitchen|project|tenant|tunnel|update|user",
    ),
    ("sc-port", &[], "close|list|open|url"),
    ("swift", &[], "build|package|run|test"),
    (
        "systemctl",
        &[],
        "daemon-reload|disable|enable|is-active|list-units|reload|restart|show|start|status|stop",
    ),
    (
        "terraform",
        &[],
        "apply|destroy|fmt|import|init|output|plan|state|validate",
    ),
    (
        "uv",
        &["--directory", "--project"],
        "add|lock|pip|python|remove|run|sync|tool|venv",
    ),
    (
        "yarn",
        &["--cwd"],
        "add|build|install|lint|remove|run|test|up|upgrade|workspace",
    ),
    ("zig", &[], "build|fmt|run|test"),
];

/// Programs that run a project's own tasks, and the words before a task's name.
const RUN_TASKS: &str = " bun composer deno just make mise npm pnpm yarn ";
const RUNS: &str = " run run-script r task ";

/// What a task's name may be made of, between `:`, `-`, `_` and `.`. A name with any other word in it
/// stays out: `npm run deploy:acme` is `npm run`.
const TASK_WORDS: &str = " all api app assets backend bench browser build bundle cargo check checks ci clean client clippy compile coverage css db default deploy dev dist doc docs down e2e eslint fast fix fmt format frontend full generate go headless image install integration js lint local migrate openapi package php preview prod production python quick release reset rust schema seed serve server setup smoke start static stop storybook style sync test tests ts tsc type typecheck types typescript ui unit up update validate verify vet watch web ";

/// A call's name for counting: its tool, or for a shell the program that runs and its subcommand,
/// such as `cargo test` or `gh pr create`. `cd kitchen && cargo test archive` is `cargo test`: what
/// only prepares the command is left out.
///
/// Every word of a command's name is a word of the tables above, never the command's own text, so no
/// quoting, heredoc or flag can bring a secret into it.
pub fn call_name(tool: &str, input: &str) -> String {
    static TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Za-z][A-Za-z0-9_-]{0,59}\z").unwrap());

    if is_shell(tool) && TOOL.is_match(tool) {
        return command_name(input);
    }
    match mcp_tool(tool) {
        Some((server, own)) if TOOL.is_match(server) && TOOL.is_match(own) => format!("{server} {own}"),
        None if TOOL.is_match(tool) => tool.to_owned(),
        _ => OTHER.to_owned(),
    }
}

fn command_name(line: &str) -> String {
    let mut names = Vec::new();
    named(line, 0, &mut names);
    let prepares = |name: &String| holds(PREPARES, name);

    names
        .iter()
        .find(|name| !prepares(name))
        .or(names.first())
        .cloned()
        .unwrap_or_else(|| OTHER.to_owned())
}

/// Lines inside lines, such as `bash -c "bash -c .."`, are read this deep.
const DEPTH: usize = 8;

/// The names of a line's commands, in their order. What a substitution runs is a part of its command
/// and has no name of its own, unless there is no command but an assignment: `out=$(cargo test)`.
fn named(line: &str, depth: usize, names: &mut Vec<String>) {
    let read = shell::read(line);
    // Where a line that cannot be read has its commands is not known.
    if depth > DEPTH || (read.commands.is_empty() && !line.trim().is_empty()) {
        names.push(OTHER.to_owned());
        return;
    }
    let mut inside = Vec::new();
    for command in &read.commands {
        let words = unwrapped(&command.words);
        let mut own = Vec::new();
        match script(words) {
            Some(line) => named(&line, depth + 1, &mut own),
            None => own.extend(simple_name(words)),
        }
        if command.inside {
            inside.append(&mut own);
        } else if own.is_empty() {
            names.append(&mut inside);
        } else {
            inside.clear();
            names.append(&mut own);
        }
    }
}

/// Programs that run the command after them, with their flags that take a value and how many words
/// they take before it.
const WRAPPERS: &[(&str, &[&str], usize)] = &[
    ("bunx", &["-p", "--package"], 0),
    ("command", &[], 0),
    ("doas", &["-u"], 0),
    ("env", &["-u", "--unset", "-C", "--chdir"], 0),
    ("exec", &["-a"], 0),
    ("nice", &["-n", "--adjustment"], 0),
    ("nohup", &[], 0),
    ("npx", &["-p", "--package"], 0),
    ("setsid", &[], 0),
    ("stdbuf", &["-i", "-o", "-e"], 0),
    ("sudo", &["-u", "-g", "-h", "-p", "-C", "-D", "--user", "--group"], 0),
    ("time", &[], 0),
    ("timeout", &["-s", "-k", "--signal", "--kill-after"], 1),
    ("uvx", &["--with", "--from", "--python", "-p"], 0),
    ("xvfb-run", &["-n", "-s", "--server-args"], 0),
];

/// `words` without the assignments and wrappers before the command. A flag it does not know may
/// leave a flag's value where the command was: that is `other`, like any word no table has.
fn unwrapped(mut words: &[String]) -> &[String] {
    static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[A-Za-z_][A-Za-z0-9_]*\+?=").unwrap());

    loop {
        let start = words
            .iter()
            .position(|word| !ASSIGNMENT.is_match(word))
            .unwrap_or(words.len());
        words = &words[start..];
        let Some((first, mut rest)) = words.split_first() else {
            return words;
        };
        let Some((_, valued, taken)) = WRAPPERS.iter().find(|(known, ..)| *known == base_name(first)) else {
            return words;
        };
        while let Some(flag) = rest.first().filter(|word| word.starts_with('-')) {
            let skip = if valued.contains(&flag.as_str()) { 2 } else { 1 };
            rest = rest.get(skip..).unwrap_or_default();
        }
        words = rest.get(*taken..).unwrap_or_default();
    }
}

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or_default()
}

/// The line that `eval`, or a shell with `-c`, runs.
fn script(words: &[String]) -> Option<String> {
    let (first, rest) = words.split_first()?;
    match base_name(first) {
        "eval" => Some(rest.join(" ")),
        "bash" | "dash" | "sh" | "zsh" => {
            let flag = rest
                .iter()
                .take_while(|word| word.starts_with('-'))
                .position(|word| !word.starts_with("--") && word.ends_with('c'))?;
            let line = &rest[flag + 1..];
            // Codex's `["bash", "-lc", "cargo test"]` as one line has lost the quotes of its last
            // word; a quoted line is one word with blanks in it, and what follows are its arguments.
            match line.first()?.contains(char::is_whitespace) {
                true => line.first().cloned(),
                false => Some(line.join(" ")),
            }
        }
        _ => None,
    }
}

/// `None` without a command.
fn simple_name(words: &[String]) -> Option<String> {
    let (first, mut rest) = words.split_first()?;
    let program = base_name(first);
    let Some((program, valued, subcommands)) = COMMANDS.iter().find(|(known, ..)| *known == program) else {
        return Some(
            known(PROGRAMS, program)
                .or_else(|| known(PREPARES, program))
                .unwrap_or(OTHER)
                .to_owned(),
        );
    };
    let subcommand = |words: &str| subcommands.split('|').find(|known| *known == words);

    // Nothing after a flag that is not known: its value could be taken for the subcommand.
    let mut next = || {
        while let Some((word, after)) = rest.split_first() {
            if valued.contains(&word.as_str()) {
                rest = after.get(1..).unwrap_or_default();
            } else if *program == "cargo" && word.starts_with('+') {
                rest = after;
            } else {
                rest = after;
                return Some(word.as_str());
            }
        }
        None
    };
    let mut name = (*program).to_owned();
    let Some(word) = next() else { return Some(name) };
    let runs_tasks = holds(RUN_TASKS, program);
    if runs_tasks && holds(RUNS, word) {
        name = format!("{name} {word}");
        if let Some(task) = next().filter(|task| is_task(task)) {
            name = format!("{name} {task}");
        }
        return Some(name);
    }
    let starts_two = subcommands
        .split('|')
        .any(|known| known.split_once(' ').is_some_and(|(first, _)| first == word));
    let found = match starts_two.then(&mut next).flatten() {
        Some(second) => subcommand(&format!("{word} {second}")).or_else(|| subcommand(word)),
        None => subcommand(word),
    };
    if let Some(found) = found {
        name = format!("{name} {found}");
    } else if starts_two {
        // `gh pr` with a word that is none of its own.
        let first = subcommands
            .split('|')
            .filter_map(|known| known.split_once(' '))
            .find(|(first, _)| *first == word);
        if let Some((first, _)) = first {
            name = format!("{name} {first}");
        }
    } else if matches!(*program, "make" | "just") && is_task(word) {
        name = format!("{name} {word}");
    }

    Some(name)
}

/// The word of a table that `word` is.
fn known(table: &'static str, word: &str) -> Option<&'static str> {
    table.split(' ').find(|known| !known.is_empty() && *known == word)
}

fn holds(table: &'static str, word: &str) -> bool {
    known(table, word).is_some()
}

fn is_task(name: &str) -> bool {
    name.split([':', '-', '_', '.']).all(|part| holds(TASK_WORDS, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_named_by_its_tool_or_its_commands_program_and_subcommand() {
        for (tool, input, name) in [
            ("Edit", "/work/a.rs", "Edit"),
            ("mcp__t3-code__pull_request_create", "{}", "t3-code pull_request_create"),
            ("Bash", "cargo test archive -- --nocapture", "cargo test"),
            (
                "Bash",
                "cd kitchen && cargo +nightly test archive 2>&1 | tail",
                "cargo test",
            ),
            ("Bash", "export A=1\ncargo clippy", "cargo clippy"),
            (
                "Bash",
                "TOKEN=hunter2 timeout 60 npm --prefix kitchen run check",
                "npm run check",
            ),
            ("Bash", "gh pr create --title 'Hide the secret'", "gh pr create"),
            ("Bash", "git -C /work commit -m secret", "git commit"),
            ("Bash", "docker compose up -d", "docker compose up"),
            ("shell", "bash -lc cargo test archive", "cargo test"),
            ("shell", "/bin/bash -c 'cd kitchen && timeout -k 5 60 npm ci'", "npm ci"),
            ("Bash", "sudo -u postgres env A=1 nice -n 5 psql", "psql"),
            ("Bash", "npx vitest run", "vitest"),
            ("shell", "bash -lc 'go test ./...'", "go test"),
            ("Bash", "mysql -phunter2 -u root", "mysql"),
            ("Bash", "grep -rn hunter2 .", "grep"),
            ("Bash", "/work/bin/deploy production", "other"),
            ("Bash", "cd /work", "cd"),
            ("Bash", "PASSWORD='two words' ls", "ls"),
            ("Bash", "$(secret)", "other"),
        ] {
            assert_eq!(call_name(tool, input), name, "{tool} {input}");
        }
    }

    #[test]
    fn a_tool_that_does_not_exist_is_told_by_its_answer() {
        for error in [
            "<tool_use_error>Error: No such tool available: Hunter2</tool_use_error>",
            "Error: No such tool available: mcp__a__b",
            "unsupported call: spawn_agent",
        ] {
            assert!(is_unknown_tool(error), "{error}");
        }
        for error in ["cat: No such file", "the log says unsupported call: x"] {
            assert!(!is_unknown_tool(error), "{error}");
        }
    }

    /// Nothing a person or an agent chose may be in a name, however it is quoted or placed.
    #[test]
    fn a_name_holds_no_word_of_the_command_that_is_not_known() {
        let key = "-----BEGIN PRIVATE KEY-----\nhunter2MIIEvQ/BKcwggSjAgEAAoIBAQC7\nhunter2\n-----END PRIVATE KEY-----";
        let mut lines: Vec<String> = [
            "printf '%s' x; echo \"-----BEGIN PRIVATE KEY-----\nhunter2/BKcwggSj\nq\" > key.pem",
            "export API_KEY=\"\nhunter2secret\n\" && deploy",
            "API_KEY=\"hunter2 secret\" ./run",
            "PASSWORD='a;hunter2 b' mysql",
            "PASSWORD=\"$(cat <<E\nhunter2\nE\n)\" mysql",
            "PASSWORD=correct\\ hunter2 mysql",
            "kubectl --token hunter2 get pods",
            "npm --otp hunter2 publish",
            "npm --auth hunter2 publish",
            "docker --password hunter2 login",
            "gh --token hunter2 pr list",
            "hunter2",
            "hunter2secret get pods",
            "/opt/hunter2/bin/hunter2",
            "TOKEN=$(gh auth hunter2) curl x",
            "sudo -u hunter2 psql hunter2",
            "sudo --unknown hunter2 psql",
            "npm run hunter2",
            "npm run test:hunter2",
            "make hunter2",
            "git hunter2",
            "git -c http.extraheader=hunter2 push",
            "git -C hunter2 hunter2",
            "cat <<EOF | hunter2\nhunter2\nEOF",
            "cat <<'EOF' > .env\nhunter2\nEOF\nhunter2",
            "bash -c \"hunter2 'hunter2'\"",
            "bash -lc \"PASSWORD='x; hunter2' gh --token hunter2 pr create\"",
            "eval \"hunter2\"",
            "\"hunter2 \nhunter2\" x",
            "'hunter2",
            "gh pr hunter2",
            "$'hunter2\\n' && \"$HUNTER\"hunter2",
            "for hunter2 in hunter2; do hunter2; done",
            "cd /hunter2 # hunter2\nhunter2",
            "docker exec hunter2 hunter2",
            "bash -lc PASSWORD=hunter2 hunter2",
            "timeout --unknown hunter2 60 cargo test",
            "timeout hunter2 hunter2",
            "env -i hunter2=1 hunter2 test",
            "cargo --config hunter2 test",
        ]
        .map(str::to_owned)
        .to_vec();
        lines.push(format!("echo \"{key}\" > key.pem"));
        lines.push(format!("KEY='{key}' deploy"));
        for line in &lines {
            for tool in ["Bash", "shell", "exec_command", "command_execution"] {
                let name = call_name(tool, line);
                assert!(
                    !name.to_lowercase().contains("hunter2") && !name.contains("KEY"),
                    "{name:?} from {line:?}"
                );
            }
        }
        for tool in ["hunter2 hunter2", "mcp__a b__hunter2", "", "x\nhunter2"] {
            assert_eq!(call_name(tool, "{}"), "other");
        }
        for (line, name) in [
            ("gh --token hunter2 pr list", "gh"),
            ("gh -R o/r pr list", "gh pr list"),
            ("PASSWORD='a;hunter2 b' mysql", "mysql"),
            ("kubectl --token hunter2 get pods", "kubectl"),
            ("sudo -u postgres psql", "psql"),
            ("hunter2", "other"),
            ("npm run hunter2", "npm run"),
        ] {
            assert_eq!(call_name("Bash", line), name, "{line}");
        }
    }
}
