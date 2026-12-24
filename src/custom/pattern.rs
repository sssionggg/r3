#![forbid(unsafe_code)]

//! Key patterns: `*` stands for any run of characters.

/// Whether `pattern` covers all of `text`.
pub fn matches(pattern: &str, text: &str) -> bool {
    let Some((head, mut rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(head) else { return false };
    while let Some((part, after)) = rest.split_once('*') {
        let Some(at) = text.find(part) else { return false };
        text = &text[at + part.len()..];
        rest = after;
    }
    text.ends_with(rest)
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn a_star_stands_for_any_run() {
        for (pattern, text) in [
            ("thread/*", "thread/abc"),
            ("*", ""),
            ("*-toggle", "palette-toggle"),
            ("a*b*c", "axxbyyc"),
            ("a*b*c", "abc"),
            ("exact", "exact"),
            ("thread/*", "thread/"),
        ] {
            assert!(matches(pattern, text), "{pattern} {text}");
        }
        for (pattern, text) in
            [("thread/*", "threads"), ("exact", "exactly"), ("a*b*c", "acb"), ("*-toggle", "toggle")]
        {
            assert!(!matches(pattern, text), "{pattern} {text}");
        }
        assert!(!matches("ab*ba", "aba"), "the ends don't overlap");
    }
}
