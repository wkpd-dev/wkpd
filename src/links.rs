//! Pulling the links out of a page's wikitext.
//!
//! A Wikipedia page is a node, and the links in it are the edges. They are
//! read here, while the text is in memory anyway, because reading them out
//! later means reading the whole dump again.
//!
//! What a link looks like, and what is done with it:
//!
//! ```text
//! [[Target]]              the target
//! [[Target|display]]      the target, not the display
//! [[Target#Section]]      the target, not the section
//! [[:Target]]             the target — a leading colon means "the page,
//!                          not the namespace", and applies in every language
//! {{Template|with a [[link]] inside}}
//! ```
//!
//! **No namespace is filtered out.** `[[Category:X]]` and `[[File:X]]` are
//! edges like any other, and which of them is an article depends on the
//! namespace — a thing the index already knows. Filtering them here would
//! need a list of prefixes in every language, and would throw away the
//! category structure, which is half the graph.

/// The links of a page, in the order they appear.
pub fn extract(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut templates = 0usize;
    let mut i = 0usize;

    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with("{{") {
            templates += 1;
            i += 2;
            continue;
        }
        if rest.starts_with("}}") {
            templates = templates.saturating_sub(1);
            i += 2;
            continue;
        }
        if rest.starts_with("[[") {
            let start = i + 2;
            let Some(offset) = text[start..].find("]]") else { break };
            let raw = &text[start..start + offset];
            i = start + offset + 2;
            if templates == 0 {
                if let Some(target) = clean(raw) {
                    out.push(target);
                }
            }
            continue;
        }
        // One character, so that a multi-byte character is never split.
        i += rest.chars().next().map(char::len_utf8).unwrap_or(1);
    }
    out
}

/// The target of a link, cleaned up.
fn clean(raw: &str) -> Option<String> {
    // [[target|display]]
    let target = raw.split('|').next().unwrap_or(raw);
    // [[target#section]]
    let target = target.split('#').next().unwrap_or(target);
    // [[:target]] — the page, not the namespace.
    let target = target.strip_prefix(':').unwrap_or(target);
    let target = target.trim();
    if target.is_empty() {
        return None;
    }

    // Underscores are spaces in a title.
    let mut out = target.replace('_', " ");
    // And the first letter is capitalised. Only ASCII: in a language whose
    // script has no case there is nothing to capitalise.
    let mut characters = out.chars();
    if let Some(first) = characters.next() {
        if first.is_ascii_lowercase() {
            let mut capitalised = String::with_capacity(out.len());
            capitalised.push(first.to_ascii_uppercase());
            capitalised.push_str(characters.as_str());
            out = capitalised;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_link() {
        assert_eq!(extract("[[Anarchism]]"), vec!["Anarchism".to_string()]);
    }

    #[test]
    fn a_link_with_a_display_and_a_section() {
        assert_eq!(
            extract("[[Anarchism|the ideology]] and [[Philosophy#History]]"),
            vec!["Anarchism".to_string(), "Philosophy".to_string()]
        );
    }

    #[test]
    fn a_leading_colon_means_the_page() {
        assert_eq!(extract("[[:Category:Politics]]"), vec!["Category:Politics".to_string()]);
    }

    #[test]
    fn underscores_are_spaces() {
        assert_eq!(extract("[[Foo_Bar]]"), vec!["Foo Bar".to_string()]);
    }

    #[test]
    fn the_first_letter_is_capitalised() {
        assert_eq!(extract("[[anarchism]]"), vec!["Anarchism".to_string()]);
    }

    #[test]
    fn links_inside_templates_are_not_the_pages_own() {
        assert_eq!(
            extract("{{see also|[[Anarchism]]}} and [[Philosophy]]"),
            vec!["Philosophy".to_string()]
        );
    }

    #[test]
    fn a_namespace_is_not_filtered_out() {
        assert_eq!(
            extract("[[Category:Politics]][[File:Flag.png]]"),
            vec!["Category:Politics".to_string(), "File:Flag.png".to_string()]
        );
    }

    #[test]
    fn a_multi_byte_character_is_never_split() {
        let text = "前言[[军事]]后记[[经济]]";
        assert_eq!(extract(text), vec!["军事".to_string(), "经济".to_string()]);
    }

    #[test]
    fn an_unclosed_link_is_ignored() {
        assert_eq!(extract("[[Anarchism"), Vec::<String>::new());
    }
}
