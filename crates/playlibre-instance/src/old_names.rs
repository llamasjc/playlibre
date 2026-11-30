//! PlayLibre used to be called Libroxel, and games saved back then (and
//! their saved data) use that name inside: the file format's name,
//! built-in pictures and sounds (`libroxel://coin`), and the names of
//! values the engine keeps on instances. [`convert`] turns such text into
//! today's, once, as it is opened: the place loader and the saved-data
//! loader call it, and the Hub calls it to move the games it keeps.

use std::borrow::Cow;

/// The old name in each spot, and what it is called now. Longer, more
/// specific names come first.
const RENAMED: [(&str, &str); 6] = [
    ("libroxel-place", "playlibre-place"),
    ("libroxel://", "playlibre://"),
    ("libroxel-attribute:", "playlibre-attribute:"),
    // The badge store's name holds a control character (U+001F), written
    // out as an escape in JSON.
    ("libroxel\\u001fbadges", "playlibre\\u001fbadges"),
    ("libroxel\u{1f}badges", "playlibre\u{1f}badges"),
    // Values kept on instances: `libroxel.physical`, `libroxel.moving` …
    ("\"libroxel.", "\"playlibre."),
];

/// `text` with the names from before the rename to PlayLibre changed to
/// today's. Borrowed, untouched, when there are none.
pub fn convert(text: &str) -> Cow<'_, str> {
    if !text.contains("libroxel") {
        return Cow::Borrowed(text);
    }
    let mut out = text.to_owned();
    for (old, new) in RENAMED {
        if out.contains(old) {
            out = out.replace(old, new);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_todays_text_alone() {
        let text = r#"{"format":"playlibre-place","version":1}"#;
        assert!(matches!(convert(text), Cow::Borrowed(_)));
    }

    #[test]
    fn renames_what_old_games_hold() {
        let old = r#"{"format":"libroxel-place","version":1,"children":[{"class":"sound",
            "properties":{"sound_id":"libroxel://coin"},"extras":{"libroxel.physical":"1 2 3 4 5"}}]}"#;
        let new = convert(old);
        assert!(!new.contains("libroxel"), "{new}");
        assert!(new.contains(r#""format":"playlibre-place""#));
        assert!(new.contains("playlibre://coin"));
        assert!(new.contains(r#""playlibre.physical""#));
        let data = "{\"libroxel\\u001fbadges\":{}}";
        assert_eq!(convert(data), "{\"playlibre\\u001fbadges\":{}}");
    }

    #[test]
    fn keeps_words_in_scripts_and_text() {
        // Only the engine's own names change, not a word someone wrote.
        assert_eq!(convert("I played libroxel all day"), "I played libroxel all day");
    }
}
