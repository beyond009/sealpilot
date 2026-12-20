//! Uploaded bytes as text, and a CSV file's delimiter.

use std::borrow::Cow;

/// The file's bytes as UTF-8: a UTF-8 byte-order mark is dropped, UTF-16 (with its mark, as spreadsheet
/// programs save "Unicode text") is converted. Anything else is passed through; invalid UTF-8 is replaced per
/// field by the reader.
pub fn utf8(bytes: &[u8]) -> Cow<'_, [u8]> {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return Cow::Borrowed(rest);
    }
    let utf16 = |le: bool| {
        let units = bytes[2..].as_chunks::<2>().0.iter().map(|c| {
            if le {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        });
        let s: String = char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{fffd}'))
            .collect();
        Cow::Owned(s.into_bytes())
    };
    if bytes.starts_with(b"\xFF\xFE") {
        return utf16(true);
    }
    if bytes.starts_with(b"\xFE\xFF") {
        return utf16(false);
    }
    Cow::Borrowed(bytes)
}

/// The delimiter of a CSV text: the one of `,` `;` tab `|` that splits the first lines into the same number of
/// fields (more than one), preferring more fields. Defaults to `,`.
pub fn delimiter(text: &[u8]) -> u8 {
    let head = &text[..text.len().min(64 << 10)];
    let lines: Vec<&[u8]> = head
        .split(|b| *b == b'\n')
        .filter(|l| !l.iter().all(|b| b.is_ascii_whitespace()))
        .take(20)
        .collect();
    // The last line may be cut off by the 64 KiB window.
    let lines = if lines.len() > 2 && head.len() < text.len() {
        &lines[..lines.len() - 1]
    } else {
        &lines[..]
    };
    let count = |line: &[u8], d: u8| {
        let mut n = 0;
        let mut quoted = false;
        for &b in line {
            if b == b'"' {
                quoted = !quoted;
            } else if b == d && !quoted {
                n += 1;
            }
        }
        n
    };
    let mut best = (b',', 0usize, 0usize);
    for d in *b",;\t|" {
        let counts: Vec<usize> = lines.iter().map(|l| count(l, d)).collect();
        let Some(&max) = counts.iter().max() else {
            continue;
        };
        if max == 0 {
            continue;
        }
        // Lines (after any title lines) that agree with the most common count.
        let mode = counts
            .iter()
            .copied()
            .filter(|c| *c > 0)
            .max_by_key(|c| counts.iter().filter(|x| *x == c).count())
            .unwrap_or(0);
        let agree = counts.iter().filter(|c| **c == mode).count();
        if (agree, mode) > (best.1, best.2) {
            best = (d, agree, mode);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boms() {
        assert_eq!(&*utf8(b"\xEF\xBB\xBFa,b"), b"a,b");
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("时间,x".encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        assert_eq!(&*utf8(&le), "时间,x".as_bytes());
        let be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("ab".encode_utf16().flat_map(|u| u.to_be_bytes()))
            .collect();
        assert_eq!(&*utf8(&be), b"ab");
    }

    #[test]
    fn delimiters() {
        assert_eq!(delimiter(b"a,b,c\n1,2,3\n"), b',');
        assert_eq!(delimiter(b"a;b;c\n1,5;2;3\n"), b';');
        assert_eq!(delimiter(b"a\tb\n1\t2\n"), b'\t');
        assert_eq!(delimiter(b"\"x,y\";b\n\"1,2\";3\n"), b';');
        assert_eq!(delimiter(b"single\n"), b',');
    }
}
