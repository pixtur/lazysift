//! Jira wiki markup (Data Center / Server) ↔ the markdown subset lazyissue renders.
//! `to_markdown` for showing issues; `to_wiki` for comments lazyissue sends.

/// Convert markdown (as typed in lazyissue's comment box) to Jira wiki markup: headings,
/// lists, quotes, code, tables, bold / italic / strikethrough, inline code, links,
/// mentions. Anything else stays as typed.
pub fn to_wiki(md: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut fence = false;
    let lines: Vec<&str> = md.lines().collect();
    let mut k = 0;
    while k < lines.len() {
        let line = lines[k];
        k += 1;
        let t = line.trim();
        if let Some(lang) = t.strip_prefix("```") {
            if fence {
                out.push("{code}".into());
            } else if lang.trim().is_empty() {
                out.push("{code}".into());
            } else {
                out.push(format!("{{code:{}}}", lang.trim()));
            }
            fence = !fence;
            continue;
        }
        if fence {
            out.push(line.to_string());
            continue;
        }
        // table: a header row followed by | --- | rows
        if t.starts_with('|') && t.ends_with('|') && t.len() > 1 {
            let cells = |r: &str| -> Vec<String> { r.trim().trim_matches('|').split('|').map(|c| inline_wiki(c.trim())).collect() };
            let next_is_rule = lines.get(k).is_some_and(|n| {
                let n = n.trim();
                n.starts_with('|') && n.trim_matches('|').split('|').all(|c| {
                    let c = c.trim();
                    !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
                })
            });
            if next_is_rule {
                out.push(format!("||{}||", cells(t).join("||")));
                k += 1; // the | --- | row
            } else {
                out.push(format!("|{}|", cells(t).join("|")));
            }
            continue;
        }
        if t == "---" || t == "***" || t == "___" {
            out.push("----".into());
            continue;
        }
        if let Some(n) = (1..=6).find(|&n| t.starts_with(&format!("{} ", "#".repeat(n)))) {
            out.push(format!("h{n}. {}", inline_wiki(t[n + 1..].trim())));
            continue;
        }
        if let Some(q) = t.strip_prefix("> ").or_else(|| (t == ">").then_some("")) {
            out.push(format!("bq. {}", inline_wiki(q)));
            continue;
        }
        // lists: two spaces of indentation per level
        let indent = line.len() - line.trim_start().len();
        let level = indent / 2 + 1;
        if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            out.push(format!("{} {}", "*".repeat(level), inline_wiki(rest)));
            continue;
        }
        if let Some(dot) = t.find(". ").filter(|&d| d > 0 && d <= 3 && t[..d].chars().all(|c| c.is_ascii_digit())) {
            out.push(format!("{} {}", "#".repeat(level), inline_wiki(&t[dot + 2..])));
            continue;
        }
        out.push(inline_wiki(line.trim_end()));
    }
    if fence {
        out.push("{code}".into()); // unclosed fence
    }
    out.join("\n")
}

/// Inline markdown → wiki: `code`, **bold**, *italic* / _italic_, ~~strike~~,
/// [text](url), <url>, @name.
fn inline_wiki(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let find = |from: usize, pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (from..c.len().saturating_sub(p.len() - 1)).find(|&j| c[j..j + p.len()] == p[..])
    };
    while i < c.len() {
        let rest = |n: usize| c[i + n..].iter().collect::<String>();
        // `code`: copied as is
        if c[i] == '`' {
            if let Some(e) = find(i + 1, "`") {
                out.push_str(&format!("{{{{{}}}}}", c[i + 1..e].iter().collect::<String>()));
                i = e + 1;
                continue;
            }
        }
        if c[i] == '*' && c.get(i + 1) == Some(&'*') {
            if let Some(e) = find(i + 2, "**").filter(|&e| e > i + 2) {
                out.push_str(&format!("*{}*", inline_wiki(&c[i + 2..e].iter().collect::<String>())));
                i = e + 2;
                continue;
            }
        }
        if c[i] == '~' && c.get(i + 1) == Some(&'~') {
            if let Some(e) = find(i + 2, "~~").filter(|&e| e > i + 2) {
                out.push_str(&format!("-{}-", inline_wiki(&c[i + 2..e].iter().collect::<String>())));
                i = e + 2;
                continue;
            }
        }
        if (c[i] == '*' || c[i] == '_') && c.get(i + 1).is_some_and(|n| !n.is_whitespace()) && (i == 0 || !c[i - 1].is_alphanumeric()) {
            let m = c[i];
            if let Some(e) = (i + 2..c.len()).find(|&j| c[j] == m && !c[j - 1].is_whitespace() && c.get(j + 1).is_none_or(|n| !n.is_alphanumeric())) {
                out.push_str(&format!("_{}_", inline_wiki(&c[i + 1..e].iter().collect::<String>())));
                i = e + 1;
                continue;
            }
        }
        if c[i] == '[' {
            if let Some(close) = find(i + 1, "](") {
                if let Some(end) = find(close + 2, ")") {
                    let text: String = c[i + 1..close].iter().collect();
                    let url: String = c[close + 2..end].iter().collect();
                    out.push_str(&format!("[{}|{}]", inline_wiki(&text), url));
                    i = end + 1;
                    continue;
                }
            }
        }
        if c[i] == '<' && (rest(1).starts_with("http://") || rest(1).starts_with("https://")) {
            if let Some(e) = find(i + 1, ">") {
                out.push_str(&format!("[{}]", c[i + 1..e].iter().collect::<String>()));
                i = e + 1;
                continue;
            }
        }
        if c[i] == '@' && (i == 0 || c[i - 1].is_whitespace()) {
            let n = c[i + 1..].iter().take_while(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-')).count();
            // a trailing dot ends the sentence, not the name
            let n = if n > 0 && c[i + n] == '.' { n - 1 } else { n };
            if n > 0 {
                out.push_str(&format!("[~{}]", c[i + 1..i + 1 + n].iter().collect::<String>()));
                i += 1 + n;
                continue;
            }
        }
        out.push(c[i]);
        i += 1;
    }
    out
}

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
    use super::{to_markdown as md, to_wiki};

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

    fn wiki(s: &str) -> String {
        to_wiki(s)
    }

    #[test]
    fn markdown_to_wiki() {
        assert_eq!(wiki("**bold** and *it* and _it_ and ~~gone~~"), "*bold* and _it_ and _it_ and -gone-");
        assert_eq!(wiki("use `a*b*c` here"), "use {{a*b*c}} here");
        assert_eq!(wiki("see [the docs](https://example.com/a) or <https://example.com>"), "see [the docs|https://example.com/a] or [https://example.com]");
        assert_eq!(wiki("ask @jdoe. Mail a@b.c"), "ask [~jdoe]. Mail a@b.c");
        assert_eq!(wiki("# Title\n## Sub"), "h1. Title\nh2. Sub");
        assert_eq!(wiki("- one\n  - nested\n1. first\n2. second"), "* one\n** nested\n# first\n# second");
        assert_eq!(wiki("> quoted"), "bq. quoted");
        assert_eq!(wiki("```rust\nlet *x* = 1;\n```"), "{code:rust}\nlet *x* = 1;\n{code}");
        assert_eq!(wiki("| A | B |\n| --- | --- |\n| 1 | **2** |"), "||A||B||\n|1|*2*|");
        assert_eq!(wiki("a * b * c, 2*3, snake_case_name"), "a * b * c, 2*3, snake_case_name");
        assert_eq!(wiki("Größe **fett** — ok"), "Größe *fett* — ok");
    }

    /// What lazyissue sends comes back the same when the comment is shown again.
    #[test]
    fn comment_round_trip() {
        for m in [
            "Plain text, with a comma.",
            "**bold** and *italic*",
            "- one\n- two",
            "1. first\n1. second", // markdown numbers the items itself
            "see [the docs](https://example.com/a)",
            "`code` here",
            "```\nraw *text*\n```",
            "| A | B |\n| --- | --- |\n| 1 | 2 |",
        ] {
            assert_eq!(md(&wiki(m)), m, "{}", wiki(m));
        }
    }

    #[test]
    fn non_ascii_text_is_kept() {
        assert_eq!(md("Größe *fett* — ok"), "Größe **fett** — ok");
    }
}
