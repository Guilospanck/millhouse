//! The markdown subset the live view shows: headings, bullets, numbered lists, fenced code
//! blocks, bold and inline code. No highlighting, no links, no nesting inside a line. The web
//! app has the same parser in TypeScript; `tests/fixtures/live-markdown.json` pins both.

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Bold(String),
    Code(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Para(Vec<Inline>),
    /// Level 1 to 6.
    Heading(u8, Vec<Inline>),
    /// Indent (leading spaces / 2) and the line's inlines.
    Bullet(usize, Vec<Inline>),
    /// The digits of the marker (`"1"` for `1. `) and the line's inlines.
    Numbered(String, Vec<Inline>),
    /// The lines between the fences, verbatim.
    Code(Vec<String>),
}

pub fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim_start().starts_with("```") {
            flush(&mut out, &mut para);
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l.to_string());
            }
            out.push(Block::Code(code));
        } else if line.trim().is_empty() {
            flush(&mut out, &mut para);
        } else if let Some(b) = line_block(line) {
            flush(&mut out, &mut para);
            out.push(b);
        } else {
            para.push(line.trim());
        }
    }
    flush(&mut out, &mut para);
    out
}

fn flush(out: &mut Vec<Block>, para: &mut Vec<&str>) {
    if !para.is_empty() {
        out.push(Block::Para(inlines(&para.join(" "))));
        para.clear();
    }
}

/// A heading, bullet or numbered line, or `None` for a plain one.
fn line_block(line: &str) -> Option<Block> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes)
        && let Some(rest) = line[hashes..].strip_prefix(' ')
    {
        return Some(Block::Heading(hashes as u8, inlines(rest.trim())));
    }
    let body = line.trim_start_matches(' ');
    let indent = (line.len() - body.len()) / 2;
    for m in ["- ", "* ", "+ "] {
        if let Some(rest) = body.strip_prefix(m) {
            return Some(Block::Bullet(indent, inlines(rest.trim())));
        }
    }
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    if digits > 0
        && let Some(rest) = body[digits..].strip_prefix(". ")
    {
        return Some(Block::Numbered(body[..digits].into(), inlines(rest.trim())));
    }
    None
}

fn inlines(s: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        let (marker, make): (&str, fn(String) -> Inline) = if rest.starts_with("**") {
            ("**", Inline::Bold)
        } else if rest.starts_with('`') {
            ("`", Inline::Code)
        } else {
            let c = rest.chars().next().unwrap_or_default();
            text.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        let after = &rest[marker.len()..];
        match after.find(marker).filter(|n| *n > 0) {
            Some(n) => {
                if !text.is_empty() {
                    out.push(Inline::Text(std::mem::take(&mut text)));
                }
                out.push(make(after[..n].to_string()));
                rest = &after[n + marker.len()..];
            }
            None => {
                text.push_str(marker);
                rest = after;
            }
        }
    }
    if !text.is_empty() {
        out.push(Inline::Text(text));
    }
    out
}

/// The language-neutral JSON shape the shared fixture holds:
/// `{"type":"para"|"heading"|"bullet"|"numbered"|"code", ...}`; inlines are
/// `{"type":"text"|"bold"|"code","text":...}`.
pub fn to_json(blocks: &[Block]) -> Value {
    fn inl(v: &[Inline]) -> Value {
        Value::Array(
            v.iter()
                .map(|i| match i {
                    Inline::Text(t) => json!({"type": "text", "text": t}),
                    Inline::Bold(t) => json!({"type": "bold", "text": t}),
                    Inline::Code(t) => json!({"type": "code", "text": t}),
                })
                .collect(),
        )
    }
    Value::Array(
        blocks
            .iter()
            .map(|b| match b {
                Block::Para(i) => json!({"type": "para", "inlines": inl(i)}),
                Block::Heading(l, i) => json!({"type": "heading", "level": l, "inlines": inl(i)}),
                Block::Bullet(n, i) => json!({"type": "bullet", "indent": n, "inlines": inl(i)}),
                Block::Numbered(n, i) => {
                    json!({"type": "numbered", "number": n, "inlines": inl(i)})
                }
                Block::Code(l) => json!({"type": "code", "lines": l}),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Inline {
        Inline::Text(s.into())
    }

    #[test]
    fn headings_bullets_and_numbers() {
        let b = blocks(
            "# One\n###### Six\n####### seven\n- a\n  * b\n    + c\n1. x\n12. y\n1) z\n#nospace",
        );
        assert_eq!(
            b,
            vec![
                Block::Heading(1, vec![t("One")]),
                Block::Heading(6, vec![t("Six")]),
                Block::Para(vec![t("####### seven")]),
                Block::Bullet(0, vec![t("a")]),
                Block::Bullet(1, vec![t("b")]),
                Block::Bullet(2, vec![t("c")]),
                Block::Numbered("1".into(), vec![t("x")]),
                Block::Numbered("12".into(), vec![t("y")]),
                Block::Para(vec![t("1) z #nospace")]),
            ]
        );
    }

    #[test]
    fn bold_and_inline_code_inside_a_line() {
        let b = blocks("a **b** c `d*e*` **`f`**");
        assert_eq!(
            b,
            vec![Block::Para(vec![
                t("a "),
                Inline::Bold("b".into()),
                t(" c "),
                Inline::Code("d*e*".into()),
                t(" "),
                Inline::Bold("`f`".into()),
            ])]
        );
    }

    #[test]
    fn a_fenced_block_keeps_its_lines_verbatim() {
        let b = blocks("before\n```rust\n  # not a heading\n\n**raw**\n```\nafter");
        assert_eq!(
            b,
            vec![
                Block::Para(vec![t("before")]),
                Block::Code(vec![
                    "  # not a heading".into(),
                    "".into(),
                    "**raw**".into()
                ]),
                Block::Para(vec![t("after")]),
            ]
        );
    }

    #[test]
    fn an_unclosed_fence_runs_to_the_end() {
        let b = blocks("```\none\ntwo");
        assert_eq!(b, vec![Block::Code(vec!["one".into(), "two".into()])]);
    }

    #[test]
    fn unmatched_markers_stay_text() {
        let b = blocks("a **b and `c\n\nd ** e ``\n\n****");
        assert_eq!(
            b,
            vec![
                Block::Para(vec![t("a **b and `c")]),
                Block::Para(vec![t("d ** e ``")]),
                Block::Para(vec![t("****")]),
            ]
        );
    }

    #[test]
    fn the_shared_fixture_cases_all_pass() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/live-markdown.json")).unwrap();
        assert!(cases.len() >= 12);
        for c in cases {
            let input = c["input"].as_str().unwrap();
            assert_eq!(to_json(&blocks(input)), c["blocks"], "input: {input:?}");
        }
    }
}
