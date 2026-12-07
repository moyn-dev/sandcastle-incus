use toml_parser::decoder::Encoding;
use toml_parser::parser::{EventReceiver, parse_document};
use toml_parser::{ErrorSink, Source, Span};

/// Syntax that TOML 1.1 added to TOML 1.0, at its first place in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Toml11 {
    pub line: usize,
    /// What it is, to follow "line N has".
    pub what: &'static str,
}

/// The first use of TOML 1.1 syntax in `text`, which must be a valid TOML 1.1 document.
///
/// The `toml` crate reads TOML 1.1 and has no switch for 1.0. The Box reads the file with
/// Python's `tomllib`, which reads TOML 1.0 up to Python 3.14. TOML 1.1 added four things, and
/// this finds each of them: `tests/kitchen_setup.rs` runs both readers over a file per thing.
pub(super) fn first_toml_1_1(text: &str) -> Option<Toml11> {
    let tokens = Source::new(text).lex().into_vec();
    let mut scan = Scan {
        text,
        inside: Vec::new(),
        comma: None,
        found: None,
    };
    parse_document(&tokens, &mut scan, &mut ());

    scan.found.map(|(offset, what)| Toml11 {
        line: text[..offset].matches('\n').count() + 1,
        what,
    })
}

#[derive(PartialEq, Eq)]
enum Container {
    Array,
    InlineTable,
}

struct Scan<'t> {
    text: &'t str,
    inside: Vec<Container>,
    /// The comma that an inline table's next pair has not yet followed.
    comma: Option<usize>,
    found: Option<(usize, &'static str)>,
}

impl Scan<'_> {
    fn find(&mut self, offset: usize, what: &'static str) {
        self.found.get_or_insert((offset, what));
    }

    fn in_inline_table(&self) -> bool {
        self.inside.last() == Some(&Container::InlineTable)
    }

    /// `\e` and `\xHH` in a basic string. Every other escape is TOML 1.0's.
    fn escapes(&mut self, span: Span) {
        let mut bytes = self.text[span.start()..span.end()].bytes().enumerate();
        while let Some((at, byte)) = bytes.next() {
            if byte != b'\\' {
                continue;
            }
            match bytes.next() {
                Some((_, b'e')) => self.find(span.start() + at, "the escape \\e in a string"),
                Some((_, b'x')) => self.find(span.start() + at, "the escape \\x in a string"),
                _ => {}
            }
        }
    }
}

impl EventReceiver for Scan<'_> {
    fn inline_table_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.inside.push(Container::InlineTable);
        true
    }

    fn inline_table_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        if let Some(comma) = self.comma.take() {
            self.find(comma, "a comma after the last pair of an inline table");
        }
        self.inside.pop();
    }

    fn array_open(&mut self, _span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.inside.push(Container::Array);
        true
    }

    fn array_close(&mut self, _span: Span, _error: &mut dyn ErrorSink) {
        self.inside.pop();
    }

    fn value_sep(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.comma = self.in_inline_table().then_some(span.start());
    }

    fn simple_key(&mut self, span: Span, kind: Option<Encoding>, _error: &mut dyn ErrorSink) {
        self.comma = None;
        if kind == Some(Encoding::BasicString) {
            self.escapes(span);
        }
    }

    fn scalar(&mut self, span: Span, kind: Option<Encoding>, _error: &mut dyn ErrorSink) {
        match kind {
            Some(Encoding::BasicString | Encoding::MlBasicString) => self.escapes(span),
            Some(Encoding::LiteralString | Encoding::MlLiteralString) => {}
            // Of the values without quotes, only a time has a colon. Its seconds follow the
            // minutes: `07:32:00`. An offset's colon comes later: `07:32-07:00`.
            None => {
                let raw = &self.text[span.start()..span.end()];
                if let Some(colon) = raw.find(':')
                    && raw.as_bytes().get(colon + 3) != Some(&b':')
                {
                    self.find(span.start(), "a time without seconds");
                }
            }
        }
    }

    fn newline(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        if self.in_inline_table() {
            self.find(span.start(), "a line break inside an inline table");
        }
    }
}
