pub fn strict_filter(text: &str) -> String {
    const SPOKEN: &[&str] =
        &["zero", "oh", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
    let words: Vec<&str> = text.split_inclusive(char::is_whitespace).collect();
    let spoken: Vec<bool> = words
        .iter()
        .map(|w| {
            SPOKEN.contains(
                &w.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase().as_str(),
            )
        })
        .collect();
    let in_run = |i: usize| {
        let (mut a, mut b) = (i, i);
        while a > 0 && spoken[a - 1] {
            a -= 1;
        }
        while b + 1 < spoken.len() && spoken[b + 1] {
            b += 1;
        }
        spoken[i] && b - a >= 2
    };
    let mut out = String::with_capacity(text.len());
    for (i, word) in words.into_iter().enumerate() {
        let core = word.trim_end();
        let lower = core.to_ascii_lowercase();
        let linky = in_run(i)
            || lower.contains("://")
            || lower.starts_with("www.")
            || (core.contains('@') && core.len() > 1)
            || [".com", ".net", ".org", ".gg", ".io", ".co", ".me", ".tv", ".ly"].iter().any(|end| {
                let bare = lower.trim_end_matches(|c: char| !c.is_alphanumeric());
                bare.ends_with(end) || lower.contains(&format!("{end}/"))
            });
        if linky {
            out.extend(std::iter::repeat_n('#', core.chars().count()));
            out.push_str(&word[core.len()..]);
            continue;
        }
        out.push_str(word);
    }
    let chars: Vec<char> = out.chars().collect();
    let mut hidden = chars.clone();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let (start, mut end, mut digits) = (i, i, 0);
        let mut j = i;
        while j < chars.len()
            && (chars[j].is_ascii_digit() || matches!(chars[j], ' ' | '-' | '.' | '(' | ')'))
        {
            if chars[j].is_ascii_digit() {
                digits += 1;
                end = j;
            }
            j += 1;
        }
        if digits >= 3 {
            for c in &mut hidden[start..=end] {
                if c.is_ascii_digit() {
                    *c = '#';
                }
            }
        }
        i = end + 1;
    }
    hidden.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_chat_hides_ways_to_get_in_touch() {
        assert_eq!(strict_filter("call me 555-123-4567"), "call me ###-###-####");
        assert_eq!(strict_filter("add me ana@mail.com ok"), "add me ############ ok");
        assert_eq!(strict_filter("go to discord.gg/abc"), "go to ##############");
        assert_eq!(strict_filter("I scored 12 points"), "I scored 12 points");
        assert_eq!(strict_filter("hi @ana"), "hi ####");
        assert_eq!(strict_filter("five five five two"), "#### #### #### ###");
        assert_eq!(strict_filter("I have one or two"), "I have one or two");
    }
}
