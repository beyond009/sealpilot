//! A small XML pull parser over any [`BufRead`], for the parts of an XLSX file. It reads one event at a time, so
//! a large sheet never sits in memory as a tree.
//!
//! Handled: elements with attributes, self-closing elements, text with the five named entities and numeric
//! character references, CDATA, comments, processing instructions and a DOCTYPE (skipped). Element and attribute
//! names keep their prefix; [`local`] drops it.

use std::io::BufRead;

use anyhow::{bail, Result};

/// One parse event.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `<name a="1">` or `<name/>` (`empty` = self-closing).
    Start {
        name: String,
        attrs: Vec<(String, String)>,
        empty: bool,
    },
    End {
        name: String,
    },
    Text(String),
    Eof,
}

/// The name without its namespace prefix: `x:row` → `row`.
pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The value of an attribute (by local name).
pub fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| local(k) == name)
        .map(|(_, v)| v.as_str())
}

pub struct Reader<R: BufRead> {
    r: R,
    /// A byte read ahead and not used yet.
    peeked: Option<u8>,
    /// Longest text or tag the reader accepts, bytes (a guard against a malformed file).
    max_token: usize,
}

impl<R: BufRead> Reader<R> {
    pub fn new(r: R) -> Reader<R> {
        Reader {
            r,
            peeked: None,
            max_token: 8 << 20,
        }
    }

    fn byte(&mut self) -> Result<Option<u8>> {
        if let Some(b) = self.peeked.take() {
            return Ok(Some(b));
        }
        let buf = self.r.fill_buf()?;
        if buf.is_empty() {
            return Ok(None);
        }
        let b = buf[0];
        self.r.consume(1);
        Ok(Some(b))
    }

    fn need(&mut self) -> Result<u8> {
        match self.byte()? {
            Some(b) => Ok(b),
            None => bail!("the XML ends in the middle of a tag"),
        }
    }

    /// Reads up to and including `end`; returns what came before it.
    fn until(&mut self, end: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            out.push(self.need()?);
            if out.ends_with(end) {
                out.truncate(out.len() - end.len());
                return Ok(out);
            }
            if out.len() > self.max_token {
                bail!("an XML token is too long");
            }
        }
    }

    /// The next event. Whitespace-only text between tags is returned too (callers that do not want it skip it).
    pub fn event(&mut self) -> Result<Event> {
        let Some(b) = self.byte()? else {
            return Ok(Event::Eof);
        };
        if b != b'<' {
            let mut raw = vec![b];
            loop {
                match self.byte()? {
                    None => break,
                    Some(b'<') => {
                        self.peeked = Some(b'<');
                        break;
                    }
                    Some(c) => raw.push(c),
                }
                if raw.len() > self.max_token {
                    bail!("an XML text is too long");
                }
            }
            return Ok(Event::Text(unescape(&String::from_utf8_lossy(&raw))));
        }
        let c = self.need()?;
        match c {
            b'?' => {
                self.until(b"?>")?;
                self.event()
            }
            b'!' => {
                let a = self.need()?;
                if a == b'-' {
                    self.need()?;
                    self.until(b"-->")?;
                    self.event()
                } else if a == b'[' {
                    // <![CDATA[ ... ]]>
                    let head = self.until(b"[")?;
                    if head != b"CDATA" {
                        bail!("unknown <![ section");
                    }
                    let body = self.until(b"]]>")?;
                    Ok(Event::Text(String::from_utf8_lossy(&body).into_owned()))
                } else {
                    // A DOCTYPE: skip it, nested brackets included.
                    let mut depth = 0i32;
                    loop {
                        match self.need()? {
                            b'[' => depth += 1,
                            b']' => depth -= 1,
                            b'>' if depth <= 0 => break,
                            _ => {}
                        }
                    }
                    self.event()
                }
            }
            b'/' => {
                let raw = self.until(b">")?;
                Ok(Event::End {
                    name: String::from_utf8_lossy(&raw).trim().to_string(),
                })
            }
            first => {
                // A start tag: read to the closing '>' outside quotes.
                let mut raw = vec![first];
                let mut quote: Option<u8> = None;
                loop {
                    let b = self.need()?;
                    match quote {
                        Some(q) if b == q => quote = None,
                        Some(_) => {}
                        None if b == b'"' || b == b'\'' => quote = Some(b),
                        None if b == b'>' => break,
                        None => {}
                    }
                    raw.push(b);
                    if raw.len() > self.max_token {
                        bail!("an XML tag is too long");
                    }
                }
                let empty = raw.last() == Some(&b'/');
                if empty {
                    raw.pop();
                }
                let s = String::from_utf8_lossy(&raw).into_owned();
                let (name, attrs) = parse_tag(&s)?;
                Ok(Event::Start { name, attrs, empty })
            }
        }
    }

    /// Reads the text inside the element just started, up to its end tag (nested tags are skipped, their text
    /// kept: `<si><r><t>a</t></r><r><t>b</t></r></si>` gives `ab`).
    pub fn text_until_end(&mut self, name: &str) -> Result<String> {
        let mut out = String::new();
        let mut depth = 0usize;
        loop {
            match self.event()? {
                Event::Text(t) => out.push_str(&t),
                Event::Start { empty: false, .. } => depth += 1,
                Event::Start { .. } => {}
                Event::End { name: n } => {
                    if depth == 0 {
                        if local(&n) != local(name) {
                            bail!("unexpected </{n}>");
                        }
                        return Ok(out);
                    }
                    depth -= 1;
                }
                Event::Eof => bail!("the XML ends inside <{name}>"),
            }
        }
    }
}

fn parse_tag(s: &str) -> Result<(String, Vec<(String, String)>)> {
    let s = s.trim();
    let name_end = s.find(|c: char| c.is_whitespace()).unwrap_or(s.len());
    let name = s[..name_end].to_string();
    if name.is_empty() {
        bail!("an XML tag without a name");
    }
    let mut attrs = Vec::new();
    let mut rest = s[name_end..].trim_start();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            break;
        };
        let key = rest[..eq].trim().to_string();
        rest = rest[eq + 1..].trim_start();
        let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            bail!("an attribute value without quotes");
        };
        let Some(close) = rest[1..].find(q) else {
            bail!("an attribute value without its closing quote");
        };
        attrs.push((key, unescape(&rest[1..1 + close])));
        rest = rest[close + 2..].trim_start();
    }
    Ok((name, attrs))
}

/// Replaces entities and character references.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(semi) = rest.find(';').filter(|&j| j <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Escapes text for an XML text node or attribute; drops characters XML 1.0 does not allow.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(s: &str) -> Vec<Event> {
        let mut r = Reader::new(s.as_bytes());
        let mut out = Vec::new();
        loop {
            match r.event().unwrap() {
                Event::Eof => return out,
                Event::Text(t) if t.trim().is_empty() => {}
                e => out.push(e),
            }
        }
    }

    #[test]
    fn tags_attributes_and_text() {
        let ev = events(
            "<?xml version=\"1.0\"?><!-- c --><x:a k='1 &amp; 2' j=\"&#65;\"><b/>t&lt;<![CDATA[<raw>]]></x:a>",
        );
        assert_eq!(
            ev[0],
            Event::Start {
                name: "x:a".into(),
                attrs: vec![("k".into(), "1 & 2".into()), ("j".into(), "A".into())],
                empty: false
            }
        );
        assert!(matches!(&ev[1], Event::Start { name, empty: true, .. } if name == "b"));
        assert_eq!(ev[2], Event::Text("t<".into()));
        assert_eq!(ev[3], Event::Text("<raw>".into()));
        assert_eq!(ev[4], Event::End { name: "x:a".into() });
    }

    #[test]
    fn rich_text_is_joined() {
        let mut r = Reader::new(
            "<si><r><t>a</t></r><r><t xml:space=\"preserve\"> b</t></r></si>".as_bytes(),
        );
        assert!(matches!(r.event().unwrap(), Event::Start { .. }));
        assert_eq!(r.text_until_end("si").unwrap(), "a b");
    }

    #[test]
    fn escape_round_trip() {
        let s = "a<b>&\"c\"\u{1}";
        assert_eq!(unescape(&escape(s)), "a<b>&\"c\"");
    }

    #[test]
    fn truncated_input_is_an_error() {
        let mut r = Reader::new("<a b=\"1".as_bytes());
        assert!(r.event().is_err());
    }
}
