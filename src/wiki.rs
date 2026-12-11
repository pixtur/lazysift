//! Jira wiki markup (Data Center / Server) → the markdown subset lazysift renders.
//! Read-only: lazysift never sends converted text back.

/// Convert a Jira wiki markup text to markdown.
pub fn to_markdown(wiki: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Inside {code} / {noformat}: copied as is. Inside {quote}: prefixed with "> ".
    let mut verbatim = false;
    let mut quote = false;
    let mut in_table = false;
    for line in wiki.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let t = line.trim();
        if verbatim {
            if let Some(rest) = strip_block_tag(t, &["{code}", "{noformat}"]) {
                verbatim = false;
                out.push("```".into());
                if !rest.is_empty() {
                    out.push(inline(rest));
                }
            } else {
                out.push(line.to_string());
            }
            continue;
        }
        if let Some((lang, rest)) = open_block(t, &["code", "noformat"]) {
            out.push(format!("```{lang}"));
            // `{code}x = 1{code}` on one line
            if let Some(end) = rest.find("{code}").or_else(|| rest.find("{noformat}")) {
                out.push(rest[..end].to_string());
                out.push("```".into());
            } else {
                verbatim = true;
                if !rest.is_empty() {
                    out.push(rest.to_string());
                }
            }
            continue;
        }
        if t.starts_with("{quote}") {
            // {quote}text{quote} on one line, or a block
            let body = t.trim_start_matches("{quote}");
            if let Some(end) = body.find("{quote}") {
                out.push(format!("> {}", inline(&body[..end])));
            } else {
                quote = !quote;
                if !body.is_empty() {
                    out.push(format!("> {}", inline(body)));
                }
            }
            continue;
        }
        if t.starts_with("{panel") || t == "{panel}" {
            continue;
        }

        let converted = block_line(t);
        // tables: markdown needs a separator row after the header
        let is_row = t.starts_with('|');
        if is_row && !in_table && t.starts_with("||") {
            let cols = t.trim_matches('|').split("||").count();
            out.push(converted);
            out.push(format!("|{}", " --- |".repeat(cols)));
        } else {
            out.push(converted);
        }
        in_table = is_row;
        if quote {
            let l = out.pop().unwrap_or_default();
            out.push(format!("> {l}"));
        }
    }
    if verbatim {
        out.push("```".into());
    }
    out.join("\n")
}

/// `{code}` / `{code:java}` / `{noformat}` at the start: (language, text after the tag).
fn open_block<'a>(t: &'a str, names: &[&str]) -> Option<(String, &'a str)> {
    for n in names {
        let open = format!("{{{n}");
        if let Some(rest) = t.strip_prefix(&open) {
            let close = rest.find('}')?;
            let params = &rest[..close];
            // language: first parameter without '=' (`{code:java}`, `{code:title=x|java}`)
            let lang = params
                .trim_start_matches(':')
                .split('|')
                .find(|p| !p.is_empty() && !p.contains('='))
                .unwrap_or("")
                .to_string();
            return Some((lang, &rest[close + 1..]));
        }
    }
    None
}

fn strip_block_tag<'a>(t: &'a str, tags: &[&str]) -> Option<&'a str> {
    tags.iter().find_map(|tag| t.find(tag).map(|i| t[i + tag.len()..].trim()))
}

/// One line outside of code blocks: headings, lists, rules, table rows.
fn block_line(t: &str) -> String {
    // h1. … h6.
    if t.len() >= 3 && t.starts_with('h') && t.as_bytes()[2] == b'.' && (b'1'..=b'6').contains(&t.as_bytes()[1]) {
        let level = (t.as_bytes()[1] - b'0') as usize;
        return format!("{} {}", "#".repeat(level), inline(t[3..].trim()));
    }
    if t == "----" {
        return "---".into();
    }
    // lists: "* a", "** b", "# one", "*# mixed"
    let marks: String = t.chars().take_while(|c| *c == '*' || *c == '#' || *c == '-').collect();
    if !marks.is_empty() && t[marks.len()..].starts_with(' ') && !(marks.starts_with('-') && marks.len() > 1) {
        let depth = marks.chars().count();
        let bullet = if marks.ends_with('#') { "1." } else { "-" };
        return format!("{}{bullet} {}", "  ".repeat(depth - 1), inline(t[marks.len()..].trim()));
    }
    // table rows: "||h1||h2||" header, "|a|b|" cells
    if t.starts_with('|') {
        let cells: Vec<String> = t
            .trim_matches('|')
            .split(if t.starts_with("||") { "||" } else { "|" })
            .map(|c| inline(c.trim()))
            .collect();
        return format!("| {} |", cells.join(" | "));
    }
    inline(t)
}

/// Inline markup: links, mentions, images, monospace, bold, italic, strike, colors.
fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..].iter().collect();
        // {{monospace}}
        if rest.starts_with("{{") {
            if let Some(end) = rest[2..].find("}}") {
                out.push('`');
                out.push_str(&rest[2..2 + end]);
                out.push('`');
                i += 2 + rest[2..2 + end].chars().count() + 2;
                continue;
            }
        }
        // {*}bold{*}, {_}italic{_}, …: markers that also work inside words
        if let Some(md) = [("{*}", "**"), ("{_}", "*"), ("{-}", "~~"), ("{+}", ""), ("{^}", ""), ("{~}", "")]
            .iter()
            .find_map(|(w, m)| rest.starts_with(w).then_some(*m))
        {
            out.push_str(md);
            i += 3;
            continue;
        }
        // `{}`: empty marker Jira's editor puts around formatted text
        if rest.starts_with("{}") {
            i += 2;
            continue;
        }
        // {color:red} … {color}, {anchor:x}: dropped
        if c == '{' {
            if let Some(end) = rest.find('}') {
                let tag = &rest[1..end];
                if tag.starts_with("color") || tag.starts_with("anchor") {
                    i += rest[..=end].chars().count();
                    continue;
                }
            }
        }
        // [text|url], [url], [~user], [^attachment]
        if c == '[' {
            if let Some(end) = rest.find(']') {
                let inner = &rest[1..end];
                let n = rest[..=end].chars().count();
                if let Some(user) = inner.strip_prefix('~') {
                    out.push_str(&format!("@{user}"));
                    i += n;
                    continue;
                }
                if let Some((text, url)) = inner.split_once('|') {
                    out.push_str(&format!("[{}]({})", inline(text), url.trim()));
                    i += n;
                    continue;
                }
                if inner.contains("://") || inner.starts_with("mailto:") {
                    out.push_str(&format!("<{}>", inner.trim()));
                    i += n;
                    continue;
                }
            }
        }
        // !image.png! or !image.png|thumbnail!
        if c == '!' {
            if let Some(end) = rest[1..].find('!') {
                let inner = &rest[1..1 + end];
                if !inner.is_empty() && !inner.contains(' ') && inner.contains('.') {
                    let name = inner.split('|').next().unwrap_or(inner);
                    out.push_str(&format!("[image: {name}]"));
                    i += inner.chars().count() + 2;
                    continue;
                }
            }
        }
        // *bold*, _italic_, -strike-, +underline+: only at word boundaries
        if matches!(c, '*' | '_' | '-' | '+') && at_word_start(&chars, i) {
            if let Some(len) = closing(&chars, i, c) {
                let inner: String = chars[i + 1..i + 1 + len].iter().collect();
                let inner = inline(&inner);
                out.push_str(&match c {
                    '*' => format!("**{inner}**"),
                    '_' => format!("*{inner}*"),
                    '-' => format!("~~{inner}~~"),
                    _ => inner,
                });
                i += len + 2;
                continue;
            }
        }
        // \\ = line break
        if rest.starts_with("\\\\") {
            out.push_str("  \n");
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The marker at `i` starts a word: start or after a space/punctuation, and a
/// non-space follows.
fn at_word_start(chars: &[char], i: usize) -> bool {
    let before_ok = i == 0 || !chars[i - 1].is_alphanumeric();
    let after_ok = chars.get(i + 1).is_some_and(|c| !c.is_whitespace() && *c != chars[i]);
    before_ok && after_ok
}

/// Length of the text up to the matching closing marker on this line, if it closes
/// a word (non-space before it, no letter or digit after it).
fn closing(chars: &[char], i: usize, m: char) -> Option<usize> {
    let mut j = i + 1;
    while j < chars.len() {
        if chars[j] == m && !chars[j - 1].is_whitespace() && chars.get(j + 1).is_none_or(|c| !c.is_alphanumeric()) {
            return (j > i + 1).then_some(j - i - 1);
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::to_markdown as md;

    #[test]
    fn headings_lists_and_rules() {
        assert_eq!(md("h1. Title\nh3. Sub"), "# Title\n### Sub");
        assert_eq!(md("* a\n** b\n# one\n## two\n*# mixed"), "- a\n  - b\n1. one\n  1. two\n  1. mixed");
        assert_eq!(md("- dash item"), "- dash item");
        assert_eq!(md("----"), "---");
        assert_eq!(md("h2."), "## ");
    }

    #[test]
    fn inline_markup() {
        assert_eq!(md("this is *bold* and _it_ and {{code}}"), "this is **bold** and *it* and `code`");
        assert_eq!(md("-gone- but a-b-c and 3 - 2 stay"), "~~gone~~ but a-b-c and 3 - 2 stay");
        assert_eq!(md("2*3*4 and snake_case_name stay"), "2*3*4 and snake_case_name stay");
        assert_eq!(md("{color:red}warning{color}"), "warning");
        assert_eq!(md("+under+"), "under");
        assert_eq!(md("*{}Commit SHA{}*: 07c2"), "**Commit SHA**: 07c2");
        assert_eq!(md(" - {*}Commit SHA{*}: {{07c2}}"), "- **Commit SHA**: `07c2`");
        assert_eq!(md("un{_}believ{_}able"), "un*believ*able");
    }

    #[test]
    fn links_mentions_images() {
        assert_eq!(md("see [the docs|https://example.com/a]"), "see [the docs](https://example.com/a)");
        assert_eq!(md("[https://example.com]"), "<https://example.com>");
        assert_eq!(md("ask [~jdoe]"), "ask @jdoe");
        assert_eq!(md("!screen.png|thumbnail!"), "[image: screen.png]");
        assert_eq!(md("Wow! Really!"), "Wow! Really!");
    }

    #[test]
    fn code_quote_and_tables() {
        assert_eq!(md("{code:java}\nint *a* = 1;\n{code}"), "```java\nint *a* = 1;\n```");
        assert_eq!(md("{noformat}\n*raw*\n{noformat}"), "```\n*raw*\n```");
        assert_eq!(md("{code}x = 1{code}"), "```\nx = 1\n```");
        assert_eq!(md("{code}\nunclosed"), "```\nunclosed\n```");
        assert_eq!(md("{quote}\nsaid *this*\n{quote}"), "> said **this**");
        assert_eq!(md("||A||B||\n|1|2|"), "| A | B |\n| --- | --- |\n| 1 | 2 |");
        assert_eq!(md("line\\\\next"), "line  \nnext");
    }

    #[test]
    fn non_ascii_text_is_kept() {
        assert_eq!(md("Größe *fett* — ok"), "Größe **fett** — ok");
    }
}
