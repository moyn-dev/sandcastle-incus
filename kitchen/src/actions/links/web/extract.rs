//! A fetched page as plain text (ADR-0008, decision 16). The HTML tokenizer alone reads it and no
//! tree is built: a tree builder takes quadratic time for deep nesting and makes a million nodes
//! of an 18 KB page of unclosed formatting elements. So nothing here recurses, at parse, walk or
//! drop. Nothing is executed and nothing else is fetched.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use url::Url;

/// The most text kept, in bytes.
pub const MAX_TEXT: usize = 200_000;
/// The most start tags read.
pub const MAX_ELEMENTS: usize = 200_000;
/// The most links kept.
const MAX_LINKS: usize = 100;
const MAX_LINK: usize = 2048;
const MAX_TITLE: usize = 200;
/// The tokenizer is quadratic in one tag's attributes, so it is fed in pieces and stopped here.
pub const DEADLINE: Duration = Duration::from_secs(5);
const PIECE: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extracted {
    pub title: Option<String>,
    pub text: String,
    /// The `http` and `https` links of the page, absolute, once each.
    pub links: Vec<String>,
    /// Whether a limit left part of the page out.
    pub cut: bool,
}

/// The page took longer to read than [`DEADLINE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the page took too long to read")]
pub struct TooSlow;

/// Plain text as it is, cut at [`MAX_TEXT`].
pub fn plain(text: &str) -> Extracted {
    let kept = &text[..text.floor_char_boundary(MAX_TEXT)];

    Extracted {
        text: kept.trim().to_owned(),
        cut: kept.len() < text.len(),
        ..Extracted::default()
    }
}

/// The text, title and links of an HTML page at `base`.
pub fn html(html: &str, base: &Url, deadline: Duration) -> Result<Extracted, TooSlow> {
    let started = Instant::now();
    let tokenizer = Tokenizer::new(Sink::new(base.clone()), TokenizerOpts::default());
    let input = BufferQueue::default();
    let mut rest = html;
    while !rest.is_empty() && !tokenizer.sink.full.get() {
        let piece;
        (piece, rest) = rest.split_at(rest.ceil_char_boundary(PIECE.min(rest.len())));
        input.push_back(StrTendril::from_slice(piece));
        let _ = tokenizer.feed(&input);
        if started.elapsed() > deadline {
            return Err(TooSlow);
        }
    }
    let cut = tokenizer.sink.full.get();
    if !cut {
        tokenizer.end();
    }
    let mut found = tokenizer.sink.found.into_inner();
    let trimmed = found.text.trim();
    let title = found.title.split_whitespace().collect::<Vec<_>>().join(" ");

    Ok(Extracted {
        title: (!title.is_empty()).then_some(title),
        text: trimmed.to_owned(),
        links: std::mem::take(&mut found.links),
        cut,
    })
}

#[derive(Default)]
struct Found {
    title: String,
    text: String,
    links: Vec<String>,
    elements: usize,
    /// How many `template` and `svg` elements are open: their text is no text of the page.
    hidden: usize,
    /// Inside an element whose text is read raw and left out, such as `script`.
    raw: bool,
    in_title: bool,
}

struct Sink {
    base: Url,
    found: RefCell<Found>,
    full: Cell<bool>,
}

impl Sink {
    fn new(base: Url) -> Self {
        Self {
            base,
            found: RefCell::default(),
            full: Cell::new(false),
        }
    }

    fn tag(&self, found: &mut Found, tag: &Tag) -> TokenSinkResult<()> {
        let name: &str = &tag.name;
        let start = tag.kind == TagKind::StartTag;
        if start {
            found.elements += 1;
            if found.elements > MAX_ELEMENTS {
                self.full.set(true);
            }
        }
        // In `svg`, a tag that closes itself holds nothing.
        let empty = tag.self_closing && found.hidden > 0;
        match name {
            "template" | "svg" if start && !tag.self_closing => found.hidden += 1,
            "template" | "svg" if !start => found.hidden = found.hidden.saturating_sub(1),
            "title" => found.in_title = start && found.hidden == 0 && found.title.is_empty(),
            "a" if start && found.hidden == 0 => self.link(found, tag),
            "script" | "style" | "iframe" | "noembed" | "noframes" | "xmp" => found.raw = start && !empty,
            "p" | "br" | "div" | "li" | "tr" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote"
            | "section" | "article" | "table" | "ul" | "ol" => push(found, "\n"),
            "td" | "th" => push(found, " "),
            _ => {}
        }
        match name {
            _ if empty => TokenSinkResult::Continue,
            "script" if start => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" | "iframe" | "noembed" | "noframes" | "xmp" if start => TokenSinkResult::RawData(RawKind::Rawtext),
            "title" | "textarea" if start => TokenSinkResult::RawData(RawKind::Rcdata),
            "plaintext" if start => TokenSinkResult::Plaintext,
            _ => TokenSinkResult::Continue,
        }
    }

    fn link(&self, found: &mut Found, tag: &Tag) {
        if found.links.len() >= MAX_LINKS {
            return;
        }
        let Some(href) = tag.attrs.iter().find(|attr| &*attr.name.local == "href") else {
            return;
        };
        let Ok(url) = self.base.join(&href.value) else {
            return;
        };
        let link = url.to_string();
        if matches!(url.scheme(), "http" | "https") && link.len() <= MAX_LINK && !found.links.contains(&link) {
            found.links.push(link);
        }
    }
}

/// Appends `text` with its white space collapsed: one space, or one newline where one was asked
/// for.
fn push(found: &mut Found, text: &str) {
    for c in text.chars() {
        if c == '\n' {
            if found.text.ends_with(' ') {
                found.text.pop();
            }
            if !found.text.is_empty() && !found.text.ends_with('\n') {
                found.text.push('\n');
            }
        } else if c.is_whitespace() {
            if !found.text.is_empty() && !found.text.ends_with([' ', '\n']) {
                found.text.push(' ');
            }
        } else if !c.is_control() {
            found.text.push(c);
        }
    }
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        if self.full.get() {
            return TokenSinkResult::Continue;
        }
        let mut found = self.found.borrow_mut();
        match token {
            Token::TagToken(tag) => return self.tag(&mut found, &tag),
            Token::CharacterTokens(text) => {
                if found.in_title {
                    let room = MAX_TITLE.saturating_sub(found.title.chars().count());
                    found.title.extend(text.chars().take(room));
                } else if !found.raw && found.hidden == 0 {
                    // A newline in the source is white space, not a new line.
                    let spaced = text.replace('\n', " ");
                    push(&mut found, &spaced);
                    if found.text.len() >= MAX_TEXT {
                        let end = found.text.floor_char_boundary(MAX_TEXT);
                        found.text.truncate(end);
                        self.full.set(true);
                    }
                }
            }
            _ => {}
        }

        TokenSinkResult::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> Extracted {
        html(source, &Url::parse("https://blog.example/post/1").unwrap(), DEADLINE).unwrap()
    }

    #[test]
    fn a_page_is_its_title_text_and_links_without_scripts_and_styles() {
        let found = read(
            "<!doctype html><html><head><title>A  &amp; widget</title><style>body{color:red}</style>\
             <script>var a = '</p><a href=\"https://script.example\">x</a>';</script></head>\
             <body><h1>Widgets</h1>\n<p>A faster\nwidget &lt;here&gt;.</p>\
             <svg><style/><script/><text>drawn</text></svg><template><p>later</p></template><!-- a comment -->\
             <p>Code: <a href=\"https://github.com/acme/widgets\">here</a>, <a href=\"/more\">more</a>, \
             <a href=\"javascript:alert(1)\">no</a></p></body></html>",
        );
        assert_eq!(found.title.as_deref(), Some("A & widget"));
        assert_eq!(found.text, "Widgets\nA faster widget <here>.\nCode: here, more, no");
        assert_eq!(
            found.links,
            ["https://github.com/acme/widgets", "https://blog.example/more"]
        );
        assert!(!found.cut);
    }

    #[test]
    fn a_million_nested_elements_end_neither_the_stack_nor_the_time() {
        let deep = format!("{}deep", "<div>".repeat(1_000_000));
        let started = Instant::now();
        let found = read(&deep);
        assert!(found.cut);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[test]
    fn unclosed_formatting_elements_make_no_more_than_their_text() {
        let mut page = String::from("<p>");
        for i in 0..1000 {
            page.push_str(&format!("<b id={i}>"));
        }
        page.push_str("</p>");
        page.push_str(&"<p>x</p>".repeat(1000));
        assert_eq!(read(&page).text.matches('x').count(), 1000);
    }

    #[test]
    fn the_text_stops_at_its_limit() {
        let found = read(&format!("<p>{}</p>", "é ".repeat(200_000)));
        assert!(found.cut && found.text.len() <= MAX_TEXT, "{}", found.text.len());
        let found = plain(&"é".repeat(150_000));
        assert!(found.cut && found.text.len() <= MAX_TEXT);
    }

    #[test]
    fn a_tag_of_very_many_attributes_is_given_up() {
        let mut page = String::from("<div ");
        for i in 0..200_000 {
            page.push_str(&format!("a{i} "));
        }
        page.push('>');
        let slow = html(
            &page,
            &Url::parse("https://a.example/").unwrap(),
            Duration::from_millis(200),
        );
        assert_eq!(slow, Err(TooSlow));
    }
}
