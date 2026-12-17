//! Dockerfile syntax highlighting for the image box: the class of each piece of a line. No
//! drawing; the box maps a class to a theme colour. Mirrored by `web/src/lib/dockerfile.ts`.
//!
//! Instruction keywords (`FROM`, `RUN`, ...) are classed only at the start of an instruction
//! (not on the lines after a trailing `\`); a line whose first character is `#` is a comment;
//! a trailing `\`, `&&` and `||` are faint; text in quotes is a string; the rest is plain.
//! Leading and inner spaces are kept exactly.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Plain,
    /// An instruction keyword: accent colour, bold.
    Keyword,
    /// A `# ...` line: faint.
    Comment,
    /// A trailing `\`, `&&`, `||`: faint.
    Joint,
    /// A quoted string.
    Str,
}

/// Every Dockerfile instruction.
pub const KEYWORDS: &[&str] = &[
    "FROM",
    "RUN",
    "CMD",
    "LABEL",
    "MAINTAINER",
    "EXPOSE",
    "ENV",
    "ADD",
    "COPY",
    "ENTRYPOINT",
    "VOLUME",
    "USER",
    "WORKDIR",
    "ARG",
    "ONBUILD",
    "STOPSIGNAL",
    "HEALTHCHECK",
    "SHELL",
];

fn push(out: &mut Vec<(Class, String)>, class: Class, text: &str) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some((c, t)) if *c == class => t.push_str(text),
        _ => out.push((class, text.to_string())),
    }
}

/// The pieces of one line; `cont`: the line before ended with `\` (this one goes on its
/// instruction, so its first word is no keyword).
fn highlight_line(line: &str, cont: bool) -> Vec<(Class, String)> {
    let mut out = vec![];
    let body = line.trim_start();
    let lead = &line[..line.len() - body.len()];
    push(&mut out, Class::Plain, lead);
    if body.starts_with('#') {
        push(&mut out, Class::Comment, body);
        return out;
    }
    let mut rest = body;
    if !cont {
        let word_end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let word = &rest[..word_end];
        let after = &rest[word_end..];
        if KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(word))
            && (after.is_empty() || after.starts_with(char::is_whitespace))
        {
            push(&mut out, Class::Keyword, word);
            rest = after;
        }
    }
    // a trailing `\` is a joint of its own
    let trimmed = rest.trim_end();
    let (rest, tail) = match trimmed.strip_suffix('\\') {
        Some(t) => {
            let t = t.trim_end();
            (t, &rest[t.len()..])
        }
        None => (rest, ""),
    };
    let cs: Vec<char> = rest.chars().collect();
    let mut i = 0;
    let mut plain = String::new();
    while i < cs.len() {
        let c = cs[i];
        if (c == '"' || c == '\'') && cs[i + 1..].contains(&c) {
            push(&mut out, Class::Plain, &std::mem::take(&mut plain));
            let end = cs[i + 1..].iter().position(|x| *x == c).unwrap() + i + 1;
            push(
                &mut out,
                Class::Str,
                &cs[i..=end].iter().collect::<String>(),
            );
            i = end + 1;
        } else if i + 1 < cs.len() && (c == '&' || c == '|') && cs[i + 1] == c {
            push(&mut out, Class::Plain, &std::mem::take(&mut plain));
            push(&mut out, Class::Joint, &format!("{c}{c}"));
            i += 2;
        } else {
            plain.push(c);
            i += 1;
        }
    }
    push(&mut out, Class::Plain, &plain);
    push(&mut out, Class::Joint, tail);
    out
}

/// The pieces of each line of a Dockerfile.
pub fn highlight(lines: &[String]) -> Vec<Vec<(Class, String)>> {
    let mut cont = false;
    lines
        .iter()
        .map(|l| {
            let out = highlight_line(l, cont);
            let t = l.trim();
            cont = !t.starts_with('#') && t.ends_with('\\');
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(l: &str) -> Vec<(Class, String)> {
        highlight(&[l.to_string()]).remove(0)
    }

    fn s(c: Class, t: &str) -> (Class, String) {
        (c, t.to_string())
    }

    #[test]
    fn a_keyword_at_the_start_of_an_instruction_is_classed_whatever_its_case() {
        assert_eq!(
            one("FROM claude-code:latest"),
            [
                s(Class::Keyword, "FROM"),
                s(Class::Plain, " claude-code:latest")
            ]
        );
        assert_eq!(
            one("user node"),
            [s(Class::Keyword, "user"), s(Class::Plain, " node")]
        );
        assert_eq!(one("USER"), [s(Class::Keyword, "USER")]);
        // not a keyword: a longer word, or an unknown one
        assert_eq!(one("RUNNER x"), [s(Class::Plain, "RUNNER x")]);
        assert_eq!(one("apt-get update"), [s(Class::Plain, "apt-get update")]);
    }

    #[test]
    fn every_instruction_is_a_keyword() {
        for k in KEYWORDS {
            assert_eq!(one(&format!("{k} x"))[0], s(Class::Keyword, k), "{k}");
        }
    }

    #[test]
    fn a_comment_line_is_faint_and_keeps_its_indent() {
        assert_eq!(
            one("# millhouse: the toolchains c"),
            [s(Class::Comment, "# millhouse: the toolchains c")]
        );
        assert_eq!(
            one("  # RUN not a keyword"),
            [
                s(Class::Plain, "  "),
                s(Class::Comment, "# RUN not a keyword")
            ]
        );
        // a # inside a command is no comment
        assert_eq!(
            one("RUN echo a#b"),
            [s(Class::Keyword, "RUN"), s(Class::Plain, " echo a#b")]
        );
    }

    #[test]
    fn continuations_and_and_and_are_faint_and_the_indent_is_kept() {
        let d: Vec<String> = [
            "RUN apt-get update \\",
            " && apt-get install --yes x \\",
            " && rm -rf /var/lib/apt/lists/*",
            "USER node",
        ]
        .map(String::from)
        .to_vec();
        let h = highlight(&d);
        assert_eq!(
            h[0],
            [
                s(Class::Keyword, "RUN"),
                s(Class::Plain, " apt-get update"),
                s(Class::Joint, " \\")
            ]
        );
        assert_eq!(
            h[1],
            [
                s(Class::Plain, " "),
                s(Class::Joint, "&&"),
                s(Class::Plain, " apt-get install --yes x"),
                s(Class::Joint, " \\")
            ]
        );
        assert_eq!(
            h[2],
            [
                s(Class::Plain, " "),
                s(Class::Joint, "&&"),
                s(Class::Plain, " rm -rf /var/lib/apt/lists/*")
            ]
        );
        assert_eq!(h[3][0], s(Class::Keyword, "USER"));
        // text of every line is the line, whole
        for (l, parts) in d.iter().zip(&h) {
            assert_eq!(&parts.iter().map(|p| p.1.as_str()).collect::<String>(), l);
        }
    }

    #[test]
    fn the_first_word_after_a_continuation_is_no_keyword() {
        let d: Vec<String> = ["RUN echo \\", "  USER x"].map(String::from).to_vec();
        assert_eq!(
            highlight(&d)[1],
            [s(Class::Plain, "  USER x")],
            "a line on a continuation"
        );
    }

    #[test]
    fn strings_are_classed_and_an_open_quote_is_plain() {
        assert_eq!(
            one("ENV A=\"x y\" B='z'"),
            [
                s(Class::Keyword, "ENV"),
                s(Class::Plain, " A="),
                s(Class::Str, "\"x y\""),
                s(Class::Plain, " B="),
                s(Class::Str, "'z'")
            ]
        );
        assert_eq!(
            one("RUN echo \"open"),
            [s(Class::Keyword, "RUN"), s(Class::Plain, " echo \"open")]
        );
    }
}
