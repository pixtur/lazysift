//! Short names for people (assignee column): initials, as lazygit shows authors.

use std::collections::{BTreeMap, HashMap};

/// (first name, last name) from a display name: "First Last", "Last, First",
/// "Last, First (Company)", "First Middle Last [X]". Parenthesized and bracketed
/// parts are ignored.
fn split_name(display: &str) -> (String, String) {
    let mut clean = String::new();
    let mut depth = 0;
    for c in display.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => clean.push(c),
            _ => {}
        }
    }
    let clean = clean.trim();
    if let Some((last, first)) = clean.split_once(',') {
        let first = first.split_whitespace().next().unwrap_or("");
        return (first.to_string(), last.trim().to_string());
    }
    let words: Vec<&str> = clean.split_whitespace().collect();
    match words.as_slice() {
        [] => (String::new(), String::new()),
        [one] => (one.to_string(), String::new()),
        [first, .., last] => (first.to_string(), last.to_string()),
    }
}

/// Lowercase, with German umlauts spelled out, so "Müller" and "Mueller" are one person.
fn canonical(s: &str) -> String {
    s.to_lowercase().replace('ä', "ae").replace('ö', "oe").replace('ü', "ue").replace('ß', "ss")
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Short names for all given display names. Two accounts of one person (same first
/// and last name, in either order) get the same short name. Different people whose
/// initials clash get two letters of the first name (`MaZ` / `MiZ`). `aliases` win.
pub fn short_names<'a>(names: impl IntoIterator<Item = &'a str>, aliases: &BTreeMap<String, String>) -> HashMap<String, String> {
    let mut person: HashMap<String, (String, String)> = HashMap::new(); // display → (first, last)
    for n in names {
        person.entry(n.to_string()).or_insert_with(|| split_name(n));
    }
    let initials = |(f, l): &(String, String)| format!("{}{}", first_chars(f, 1), first_chars(l, 1)).to_uppercase();
    // initials → distinct canonical persons using them
    let mut by_initials: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for p in person.values() {
        let key = (canonical(&p.0), canonical(&p.1));
        let v = by_initials.entry(initials(p)).or_default();
        if !v.contains(&key) {
            v.push(key);
        }
    }
    person
        .into_iter()
        .map(|(display, p)| {
            let short = if let Some(a) = aliases.get(&display) {
                a.clone()
            } else {
                let base = initials(&p);
                if by_initials.get(&base).is_some_and(|v| v.len() > 1) {
                    let mut f = first_chars(&p.0, 2);
                    if let Some(c) = f.get_mut(..1) {
                        c.make_ascii_uppercase();
                    }
                    format!("{f}{}", first_chars(&p.1, 1).to_uppercase())
                } else {
                    base
                }
            };
            (display, short)
        })
        .collect()
}

/// A stable color index for a short name, so one person always has one color.
pub fn color_index(short: &str, n: usize) -> usize {
    (short.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32) as usize) % n.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shorts(names: &[&str]) -> Vec<String> {
        let m = short_names(names.iter().copied(), &BTreeMap::new());
        names.iter().map(|n| m[*n].clone()).collect()
    }

    #[test]
    fn name_forms() {
        assert_eq!(split_name("Jane Doe"), ("Jane".into(), "Doe".into()));
        assert_eq!(split_name("Doe, Jane (ACME: SVC)"), ("Jane".into(), "Doe".into()));
        assert_eq!(split_name("Doe, Jane (ACME) [X]"), ("Jane".into(), "Doe".into()));
        assert_eq!(split_name("Jane Mary Doe"), ("Jane".into(), "Doe".into()));
        assert_eq!(split_name("admin"), ("admin".into(), String::new()));
    }

    #[test]
    fn same_person_two_accounts_share_initials() {
        assert_eq!(shorts(&["Jane Doe", "Doe, Jane (ACME)"]), vec!["JD", "JD"]);
        assert_eq!(shorts(&["Karl Müller", "Mueller, Karl (ACME)"]), vec!["KM", "KM"]);
    }

    #[test]
    fn clashing_initials_get_a_second_letter() {
        assert_eq!(shorts(&["Max Zahl", "Mia Zahl", "Jane Doe"]), vec!["MaZ", "MiZ", "JD"]);
    }

    #[test]
    fn aliases_win() {
        let mut a = BTreeMap::new();
        a.insert("Doe, Jane (ACME)".to_string(), "JaneD".to_string());
        let m = short_names(["Doe, Jane (ACME)", "Jane Doe"], &a);
        assert_eq!(m["Doe, Jane (ACME)"], "JaneD");
        assert_eq!(m["Jane Doe"], "JD");
    }

    #[test]
    fn color_is_stable() {
        assert_eq!(color_index("JD", 6), color_index("JD", 6));
        assert!(color_index("MaZ", 6) < 6);
    }
}
