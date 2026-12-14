//! Language hints for providers that accept a prompt-style instruction.
//!
//! A TTS model that only sees the spoken text guesses the language from it.
//! Very short text gives it little to guess from, and a style instruction in
//! another language can flip the answer — a single German word once came back
//! as an English interjection. The document's `lang` is therefore passed along
//! where the provider has a field for it, and repeated as a short directive in
//! the instructions where it has not.

/// The directive for a BCP 47 tag, in the language it asks for.
pub fn directive(lang: &str) -> Option<&'static str> {
    let primary = lang.split(['-', '_']).next()?.to_ascii_lowercase();
    Some(match primary.as_str() {
        "de" => "Sprich Deutsch.",
        "en" => "Speak English.",
        "fr" => "Parle français.",
        "es" => "Habla español.",
        "it" => "Parla italiano.",
        "nl" => "Spreek Nederlands.",
        "pt" => "Fala português.",
        "pl" => "Mów po polsku.",
        "tr" => "Türkçe konuş.",
        "ru" => "Говори по-русски.",
        _ => return None,
    })
}

/// The instruction text: the style, then the language directive.
pub fn instructions(style: Option<&str>, lang: &str) -> Option<String> {
    let style = style.map(str::trim).filter(|style| !style.is_empty());
    let directive = directive(lang);
    match (style, directive) {
        (Some(style), Some(directive)) => Some(format!("{style} {directive}")),
        (Some(style), None) => Some(style.to_string()),
        (None, Some(directive)) => Some(directive.to_string()),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_tags_map_to_a_directive() {
        assert_eq!(directive("de"), Some("Sprich Deutsch."));
        assert_eq!(directive("de-DE"), Some("Sprich Deutsch."));
        assert_eq!(directive("en-GB"), Some("Speak English."));
        assert_eq!(directive("de_AT"), Some("Sprich Deutsch."));
    }

    #[test]
    fn unknown_tags_stay_silent() {
        assert_eq!(directive("xx"), None);
        assert_eq!(directive(""), None);
    }

    #[test]
    fn instructions_combine_style_and_language() {
        assert_eq!(
            instructions(Some("warm"), "de").as_deref(),
            Some("warm Sprich Deutsch.")
        );
        assert_eq!(instructions(None, "de").as_deref(), Some("Sprich Deutsch."));
        assert_eq!(instructions(Some("warm"), "xx").as_deref(), Some("warm"));
        assert_eq!(instructions(None, "xx"), None);
        assert_eq!(instructions(Some("  "), "xx"), None);
    }
}
