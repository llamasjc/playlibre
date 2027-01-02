//! The words the shared screens use. The browser version is in English for
//! now; the app's translations live with the app.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    Chinese,
    Japanese,
}

pub fn current() -> Language {
    Language::English
}

pub fn t(english: &str) -> &str {
    english
}

pub fn tf(english: &str, values: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut text = english.to_owned();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), &value.to_string());
    }
    text
}
