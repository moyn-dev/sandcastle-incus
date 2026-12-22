//! A command line as the shell reads it, as far as telling its simple commands apart needs: quotes,
//! comments, heredocs, `;` `&&` `||` `|` `&`, subshells, substitutions and compound commands. It
//! runs nothing and expands nothing: a variable stays as it is written. What it cannot read marks
//! the tree [`broken`](Tree::broken). The text is a Box's, so nesting is bounded.

/// How deep commands may nest.
const DEPTH: usize = 40;

#[derive(Debug, Default)]
pub struct Tree {
    pub root: Vec<Node>,
    /// Not all of the line was understood.
    pub broken: bool,
}

#[derive(Debug)]
pub enum Node {
    Simple(Simple),
    /// `a | b`
    Pipe(Vec<Node>),
    /// `a && b`
    And(Vec<Node>),
    /// `a || b`
    Or(Vec<Node>),
    /// `(a; b)` and `{ a; b; }`
    Group(Vec<Node>, Redirects),
    /// `! a`
    Not(Box<Node>),
    /// `a &`
    Background(Box<Node>),
    /// `if`, `case`, a loop or a function: which of its commands ran is not in the line.
    Block {
        body: Vec<Node>,
        repeats: bool,
        redirects: Redirects,
    },
}

/// One command with its words, quotes removed.
#[derive(Debug, Default)]
pub struct Simple {
    pub words: Vec<String>,
    pub redirects: Redirects,
    /// The commands in its substitutions.
    pub inner: Vec<Node>,
}

#[derive(Debug, Default, Clone)]
pub struct Redirects {
    /// The file its output goes to.
    pub output: Option<String>,
    /// Its errors go somewhere else than its output.
    pub errors_apart: bool,
    /// The file it reads.
    pub input: Option<String>,
    /// The text of its heredoc or here-string.
    pub text: Option<String>,
}

pub fn parse(line: &str) -> Tree {
    parse_at(line, 0)
}

fn parse_at(line: &str, depth: usize) -> Tree {
    let mut parser = Parser {
        chars: line.chars().collect(),
        at: 0,
        depth,
        broken: depth > DEPTH,
        waiting: Vec::new(),
        texts: Vec::new(),
    };
    let mut root = Vec::new();
    while !parser.broken && parser.peek().is_some() {
        root.append(&mut parser.sequence());
        if parser.next().is_some() {
            // A `)` or a word such as `done` that closes nothing.
            parser.broken = true;
        }
    }
    let broken = parser.broken || !parser.waiting.is_empty();
    let mut texts = parser.texts;
    root.iter_mut().for_each(|node| fill(node, &mut texts));

    Tree { root, broken }
}

/// Puts each heredoc's text, which the line has after the command, where the command waits for it.
fn fill(node: &mut Node, texts: &mut [Option<String>]) {
    let take = |redirects: &mut Redirects, texts: &mut [Option<String>]| {
        if let Some(index) = redirects
            .text
            .as_deref()
            .and_then(|text| text.strip_prefix(HEREDOC))
            .and_then(|index| index.parse::<usize>().ok())
        {
            redirects.text = texts.get_mut(index).and_then(Option::take);
        }
    };
    match node {
        Node::Simple(simple) => {
            take(&mut simple.redirects, texts);
            simple.inner.iter_mut().for_each(|node| fill(node, texts));
        }
        Node::Pipe(nodes) | Node::And(nodes) | Node::Or(nodes) => nodes.iter_mut().for_each(|node| fill(node, texts)),
        Node::Group(body, redirects) | Node::Block { body, redirects, .. } => {
            take(redirects, texts);
            body.iter_mut().for_each(|node| fill(node, texts));
        }
        Node::Not(node) | Node::Background(node) => fill(node, texts),
    }
}

/// Marks the place of a heredoc's text until the text is read. No line holds a NUL.
const HEREDOC: &str = "\0";

/// Words that end a sequence where a command could start.
const CLOSERS: [&str; 8] = ["then", "do", "done", "fi", "else", "elif", "esac", "}"];

struct Parser {
    chars: Vec<char>,
    at: usize,
    depth: usize,
    broken: bool,
    /// Heredocs whose text starts after the next line end: the word that ends each, and whether
    /// tabs before it do not count.
    waiting: Vec<(String, bool, usize)>,
    texts: Vec<Option<String>>,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn starts(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(index, c)| self.chars.get(self.at + index) == Some(&c))
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.starts(text);
        if found {
            self.at += text.chars().count();
        }
        found
    }

    /// Blanks, line continuations and a comment.
    fn blanks(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r') => self.at += 1,
                Some('\\') if self.starts("\\\n") => self.at += 2,
                Some('#')
                    if self.at == 0
                        || self.chars[self.at - 1].is_whitespace()
                        || ";&|()".contains(self.chars[self.at - 1]) =>
                {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// Blanks and line ends, with the heredocs after them.
    fn lines(&mut self) {
        loop {
            self.blanks();
            if self.peek() != Some('\n') {
                return;
            }
            self.at += 1;
            self.heredocs();
        }
    }

    fn heredocs(&mut self) {
        for (end, tabs, index) in std::mem::take(&mut self.waiting) {
            let mut text = String::new();
            loop {
                if self.peek().is_none() {
                    break;
                }
                let start = self.at;
                while self.peek().is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
                let line: String = self.chars[start..self.at].iter().collect();
                self.at = (self.at + 1).min(self.chars.len());
                let compared = if tabs { line.trim_start_matches('\t') } else { &line };
                if compared.trim_end_matches('\r') == end {
                    break;
                }
                text.push_str(&line);
                text.push('\n');
            }
            self.texts[index] = Some(text);
        }
    }

    /// The bare word that starts here, without taking it.
    fn bare(&self) -> String {
        self.chars[self.at..]
            .iter()
            .take(12)
            .take_while(|c| !c.is_whitespace() && !";&|()<>".contains(**c))
            .collect()
    }

    /// Commands up to the end, a `)`, a `;;` or a closing word, which stay.
    fn sequence(&mut self) -> Vec<Node> {
        let mut nodes = Vec::new();
        self.depth += 1;
        if self.depth > DEPTH {
            self.broken = true;
        }
        while !self.broken {
            self.lines();
            if self.eat(";") {
                if self.peek() == Some(';') {
                    self.at -= 1;
                    break;
                }
                continue;
            }
            if matches!(self.peek(), None | Some(')')) || CLOSERS.contains(&self.bare().as_str()) {
                break;
            }
            let start = self.at;
            let node = self.and_or();
            self.blanks();
            if self.starts("&") {
                self.at += 1;
                nodes.push(Node::Background(Box::new(node)));
            } else {
                nodes.push(node);
            }
            if self.at == start {
                self.broken = true;
            }
        }
        self.depth -= 1;

        nodes
    }

    fn and_or(&mut self) -> Node {
        let mut left = self.pipe();
        loop {
            self.blanks();
            let and = self.starts("&&");
            if self.broken || !(self.eat("&&") || self.eat("||")) {
                return left;
            }
            self.lines();
            let right = self.pipe();
            left = match (left, and) {
                (Node::And(mut nodes), true) => {
                    nodes.push(right);
                    Node::And(nodes)
                }
                (Node::Or(mut nodes), false) => {
                    nodes.push(right);
                    Node::Or(nodes)
                }
                (left, true) => Node::And(vec![left, right]),
                (left, false) => Node::Or(vec![left, right]),
            };
        }
    }

    fn pipe(&mut self) -> Node {
        self.blanks();
        let not = self.bare() == "!";
        if not {
            self.at += 1;
        }
        let mut nodes = vec![self.command()];
        loop {
            self.blanks();
            if self.broken || self.starts("||") || !(self.eat("|&") || self.eat("|")) {
                break;
            }
            self.lines();
            nodes.push(self.command());
        }
        let node = match nodes.len() {
            1 => nodes.remove(0),
            _ => Node::Pipe(nodes),
        };

        if not { Node::Not(Box::new(node)) } else { node }
    }

    fn command(&mut self) -> Node {
        self.blanks();
        if self.starts("((") {
            self.at += 1;
            self.balanced('(', ')');
            return Node::Simple(Simple {
                words: vec!["((".to_owned()],
                ..Simple::default()
            });
        }
        if self.eat("(") {
            let body = self.sequence();
            self.broken |= !self.eat(")");
            return Node::Group(body, self.redirects());
        }
        match self.bare().as_str() {
            "{" => {
                self.at += 1;
                let body = self.sequence();
                self.close("}");
                Node::Group(body, self.redirects())
            }
            "if" => {
                self.at += 2;
                self.block(&["then", "elif", "else"], "fi", false)
            }
            word @ ("while" | "until") => {
                self.at += word.len();
                self.block(&["do"], "done", true)
            }
            word @ ("for" | "select") => {
                self.at += word.len();
                self.blanks();
                if self.starts("((") {
                    self.balanced('(', ')');
                }
                let mut head = Simple::default();
                while !self.broken && !matches!(self.peek(), None | Some('\n' | ';')) && self.bare() != "do" {
                    let start = self.at;
                    self.word(&mut head);
                    self.blanks();
                    self.broken |= self.at == start;
                }
                self.block(&["do"], "done", true)
            }
            "case" => self.case(),
            "function" => {
                self.at += "function".len();
                self.blanks();
                self.word(&mut Simple::default());
                self.blanks();
                self.eat("()");
                self.function()
            }
            "[[" => {
                self.at += 2;
                while self.peek().is_some() && !self.starts("]]") {
                    match self.peek() {
                        Some('\'' | '"' | '$' | '`') => {
                            self.word(&mut Simple::default());
                        }
                        _ => self.at += 1,
                    }
                }
                self.broken |= !self.eat("]]");
                Node::Simple(Simple {
                    words: vec!["[[".to_owned()],
                    ..Simple::default()
                })
            }
            _ => self.simple(),
        }
    }

    fn close(&mut self, word: &str) {
        self.lines();
        if self.bare() == word {
            self.at += word.len();
        } else {
            self.broken = true;
        }
    }

    fn block(&mut self, between: &[&str], end: &str, repeats: bool) -> Node {
        let mut body = Vec::new();
        while !self.broken {
            body.append(&mut self.sequence());
            let word = self.bare();
            self.at += word.chars().count();
            if word == end {
                break;
            }
            self.broken |= !between.contains(&word.as_str());
        }

        Node::Block {
            body,
            repeats,
            redirects: self.redirects(),
        }
    }

    fn case(&mut self) -> Node {
        self.at += "case".len();
        self.blanks();
        self.word(&mut Simple::default());
        self.lines();
        self.close("in");
        let mut body = Vec::new();
        while !self.broken {
            self.lines();
            if self.bare() == "esac" {
                self.at += "esac".len();
                break;
            }
            self.eat("(");
            while self.peek().is_some_and(|c| c != ')') {
                self.at += 1;
            }
            self.broken |= !self.eat(")");
            body.append(&mut self.sequence());
            if self.eat(";;") {
                self.eat("&");
            }
        }

        Node::Block {
            body,
            repeats: false,
            redirects: self.redirects(),
        }
    }

    fn function(&mut self) -> Node {
        self.lines();
        self.depth += 1;
        if self.depth > DEPTH {
            self.broken = true;
        }
        let body = if self.broken { Vec::new() } else { vec![self.command()] };
        self.depth -= 1;

        Node::Block {
            body,
            repeats: false,
            redirects: Redirects::default(),
        }
    }

    fn redirects(&mut self) -> Redirects {
        let mut simple = Simple::default();
        loop {
            self.blanks();
            if self.broken || !self.redirect(&mut simple) {
                return simple.redirects;
            }
        }
    }

    fn simple(&mut self) -> Node {
        let mut simple = Simple::default();
        while !self.broken {
            self.blanks();
            if self.redirect(&mut simple) {
                continue;
            }
            match self.peek() {
                None | Some('\n' | ';' | '&' | '|' | ')') => break,
                Some('(') => {
                    if simple.words.len() == 1 && self.eat("()") {
                        return self.function();
                    }
                    self.broken = true;
                }
                _ => {
                    let start = self.at;
                    let word = self.word(&mut simple);
                    simple.words.push(word);
                    self.broken |= self.at == start;
                }
            }
        }

        Node::Simple(simple)
    }

    /// Takes a redirection, if one starts here.
    fn redirect(&mut self, simple: &mut Simple) -> bool {
        let start = self.at;
        let both = self.starts("&>");
        if both {
            self.at += 1;
        }
        let digits = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        let from: String = self.chars[digits..self.at].iter().collect();
        if !matches!(self.peek(), Some('<' | '>')) || self.starts("<(") || self.starts(">(") {
            self.at = start;
            return false;
        }
        if self.eat("<<<") {
            self.blanks();
            simple.redirects.text = Some(self.word(simple));
        } else if self.eat("<<") {
            let tabs = self.eat("-");
            self.blanks();
            let end = self.word(&mut Simple::default());
            simple.redirects.text = Some(format!("{HEREDOC}{}", self.texts.len()));
            self.waiting.push((end, tabs, self.texts.len()));
            self.texts.push(None);
        } else if self.eat("<") {
            self.eat("&");
            self.blanks();
            simple.redirects.input = Some(self.word(simple));
        } else {
            self.at += 1;
            let _ = self.eat(">") || self.eat("|");
            let copies = self.eat("&");
            self.blanks();
            let target = self.word(simple);
            let copies = copies && (target == "-" || target.chars().all(|c| c.is_ascii_digit()));
            match (from.as_str(), copies) {
                ("" | "1", false) => simple.redirects.output = Some(target),
                ("2", false) => simple.redirects.errors_apart = true,
                // `>&2`: the output goes where the errors go, which a reader sees too.
                _ => {}
            }
        }

        true
    }

    /// One word with its quotes removed. The commands of its substitutions go to `simple`.
    fn word(&mut self, simple: &mut Simple) -> String {
        let mut word = String::new();
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' | '\n' | ';' | '&' | '|' | ')' => break,
                '<' | '>' if self.chars.get(self.at + 1) == Some(&'(') && word.is_empty() => {
                    self.at += 2;
                    self.substitution(simple);
                    word.push_str("<()");
                }
                '<' | '>' => break,
                '(' if word.ends_with('=') => {
                    self.balanced('(', ')');
                    word.push_str("()");
                }
                '(' => break,
                '\'' => {
                    self.at += 1;
                    loop {
                        match self.next() {
                            Some('\'') => break,
                            Some(c) => word.push(c),
                            None => {
                                self.broken = true;
                                break;
                            }
                        }
                    }
                }
                '"' => {
                    self.at += 1;
                    self.quoted(simple, &mut word);
                }
                '\\' => {
                    self.at += 1;
                    match self.next() {
                        Some('\n') | None => {}
                        Some(c) => word.push(c),
                    }
                }
                '$' | '`' => self.expansion(simple, &mut word),
                _ => {
                    self.at += 1;
                    word.push(c);
                }
            }
        }

        word
    }

    /// The rest of a text in double quotes.
    fn quoted(&mut self, simple: &mut Simple, word: &mut String) {
        while !self.broken {
            match self.peek() {
                Some('"') => {
                    self.at += 1;
                    return;
                }
                Some('\\') => {
                    self.at += 1;
                    match self.next() {
                        Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                        Some('\n') => {}
                        Some(c) => word.extend(['\\', c]),
                        None => self.broken = true,
                    }
                }
                Some('$' | '`') => self.expansion(simple, word),
                Some(c) => {
                    self.at += 1;
                    word.push(c);
                }
                None => self.broken = true,
            }
        }
    }

    fn expansion(&mut self, simple: &mut Simple, word: &mut String) {
        if self.eat("`") {
            let mut inner = String::new();
            loop {
                match self.next() {
                    Some('`') => break,
                    Some('\\') => inner.extend(self.next()),
                    Some(c) => inner.push(c),
                    None => {
                        self.broken = true;
                        return;
                    }
                }
            }
            let mut tree = parse_at(&inner, self.depth + 1);
            self.broken |= tree.broken;
            simple.inner.append(&mut tree.root);
            word.push_str("$()");
        } else if self.starts("$((") {
            self.at += 1;
            self.balanced('(', ')');
            word.push_str("$()");
        } else if self.eat("$(") {
            self.substitution(simple);
            word.push_str("$()");
        } else if self.starts("${") {
            let start = self.at;
            self.at += 1;
            self.balanced('{', '}');
            word.extend(&self.chars[start..self.at]);
        } else if self.eat("$'") {
            loop {
                match self.next() {
                    Some('\'') => break,
                    Some('\\') => word.extend(self.next()),
                    Some(c) => word.push(c),
                    None => {
                        self.broken = true;
                        break;
                    }
                }
            }
        } else {
            self.at += 1;
            word.push('$');
        }
    }

    fn substitution(&mut self, simple: &mut Simple) {
        // A heredoc inside belongs to a line inside.
        let outside = std::mem::take(&mut self.waiting);
        let mut inner = self.sequence();
        self.broken |= !self.eat(")") || !self.waiting.is_empty();
        self.waiting = outside;
        simple.inner.append(&mut inner);
    }

    /// Skips from an opening character to the one that closes it.
    fn balanced(&mut self, open: char, close: char) {
        let mut depth = 0;
        while let Some(c) = self.next() {
            if c == '\\' {
                self.at += 1;
            } else if c == '\'' && open == '(' {
                while self.next().is_some_and(|c| c != '\'') {}
            } else if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
        }
        self.broken = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The simple commands of a line, each as its words joined by a bar, in order.
    fn commands(line: &str) -> Vec<String> {
        fn add(node: &Node, found: &mut Vec<String>) {
            match node {
                Node::Simple(simple) => {
                    simple.inner.iter().for_each(|node| add(node, found));
                    found.push(simple.words.join("|"));
                }
                Node::Pipe(nodes) | Node::And(nodes) | Node::Or(nodes) | Node::Group(nodes, _) => {
                    nodes.iter().for_each(|node| add(node, found));
                }
                Node::Block { body, .. } => body.iter().for_each(|node| add(node, found)),
                Node::Not(node) | Node::Background(node) => add(node, found),
            }
        }
        let tree = parse(line);
        assert!(!tree.broken, "{line}");
        let mut found = Vec::new();
        tree.root.iter().for_each(|node| add(node, &mut found));

        found
    }

    #[test]
    fn a_line_is_its_simple_commands() {
        for (line, expected) in [
            ("a 'b; c' \"d && e\" f\\ g", vec!["a|b; c|d && e|f g"]),
            ("a;b&&c||d|e &f", vec!["a", "b", "c", "d", "e", "f"]),
            ("a 2>&1 >/tmp/x | b", vec!["a", "b"]),
            ("a # b; c\nd", vec!["a", "d"]),
            ("a#b c", vec!["a#b|c"]),
            (
                "if a; then b; elif c; then d; else e; fi; f",
                vec!["a", "b", "c", "d", "e", "f"],
            ),
            ("for x in 1 2; do a $x; done", vec!["a|$x"]),
            ("for ((i=0;i<3;i++)); do a; done", vec!["a"]),
            ("while read l; do a; done < f", vec!["read|l", "a"]),
            ("case $x in a|b) c;; *) d;; esac", vec!["c", "d"]),
            ("f() { a; }; f", vec!["a", "f"]),
            ("[[ -f a && b ]] && c", vec!["[[", "c"]),
            ("a=$(b \"$(c)\") d", vec!["c", "b|$()", "a=$()|d"]),
            ("a `b c`", vec!["b|c", "a|$()"]),
            ("x=(a b) c", vec!["x=()|c"]),
            ("a \"${b:-'}\" $((1+2))", vec!["a|${b:-'}|$()"]),
            ("diff <(a) <(b)", vec!["a", "b", "diff|<()|<()"]),
            ("a <<E && b\nit's (text\nE\nc", vec!["a", "b", "c"]),
            ("a \"$(b <<'E'\n) \" '\nE\n)\"; c", vec!["b", "a|$()", "c"]),
            ("a \\\n  b", vec!["a|b"]),
        ] {
            assert_eq!(commands(line), expected, "{line}");
        }
    }

    #[test]
    fn a_heredoc_is_its_commands_text() {
        let tree = parse("bash <<-E\n\tcargo test\n\tE\n");
        let [Node::Simple(simple)] = &tree.root[..] else {
            panic!("{tree:?}");
        };

        assert_eq!(simple.redirects.text.as_deref(), Some("\tcargo test\n"));
    }

    #[test]
    fn a_line_that_does_not_parse_is_broken_and_ends() {
        for line in ["a 'b", "a )", "if a; then b", "done", "a \"$(b\"", "cat <<E"] {
            let broken = parse(line).broken;
            assert!(broken, "{line}");
        }
        assert!(parse(&"(".repeat(100_000)).broken);
        assert!(parse(&"$(".repeat(100_000)).broken);
        assert!(parse(&"f() ".repeat(100_000)).broken);
    }
}
