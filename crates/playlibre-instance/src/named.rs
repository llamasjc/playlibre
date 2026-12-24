//! Values kept by name (attributes, and properties without a setting of
//! their own), in a small sorted list.
//!
//! Most instances that have any carry one or two, and a sorted list holds
//! those in a few dozen bytes where a `BTreeMap` takes a node of room for
//! eleven (over half a kilobyte), on tens of thousands of parts.

use std::collections::BTreeMap;
use std::fmt;

use crate::PropertyValue;

/// Values by name, kept sorted by name.
#[derive(Clone, Default, PartialEq)]
pub struct NamedValues(Vec<(String, PropertyValue)>);

/// Lists up to this long are looked through from the start.
const FEW: usize = 16;

impl NamedValues {
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    fn find(&self, name: &str) -> Result<usize, usize> {
        self.0.binary_search_by(|(k, _)| k.as_str().cmp(name))
    }

    pub fn get(&self, name: &str) -> Option<&PropertyValue> {
        if self.0.len() > FEW {
            return self.find(name).ok().map(|i| &self.0[i].1);
        }
        // Names of other lengths are passed over without reading them.
        self.0.iter().find(|(k, _)| k.len() == name.len() && k == name).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut PropertyValue> {
        self.find(name).ok().map(|i| &mut self.0[i].1)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Sets `name`, returning the value it had.
    pub fn insert(&mut self, name: String, value: PropertyValue) -> Option<PropertyValue> {
        match self.find(&name) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].1, value)),
            Err(i) => {
                // Grown one at a time: most lists stay at one or two.
                self.0.reserve_exact(1);
                self.0.insert(i, (name, value));
                None
            }
        }
    }

    /// Takes `name` out, returning the value it had.
    pub fn remove(&mut self, name: &str) -> Option<PropertyValue> {
        let i = self.find(name).ok()?;
        let (_, value) = self.0.remove(i);
        if self.0.is_empty() {
            self.0 = Vec::new();
        }
        Some(value)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every name and value, in name order.
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = (&String, &PropertyValue)> + DoubleEndedIterator + Clone {
        self.0.iter().map(|(k, v)| (k, v))
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = &String> + DoubleEndedIterator + Clone {
        self.0.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl ExactSizeIterator<Item = &PropertyValue> + DoubleEndedIterator + Clone {
        self.0.iter().map(|(_, v)| v)
    }

    /// The names from `first` on, in name order.
    pub fn from_name(&self, first: &str) -> impl Iterator<Item = (&String, &PropertyValue)> {
        let at = self.find(first).unwrap_or_else(|i| i);
        self.0[at..].iter().map(|(k, v)| (k, v))
    }

    /// The same values in a map.
    #[cfg(test)]
    fn to_map(&self) -> BTreeMap<String, PropertyValue> {
        self.0.iter().cloned().collect()
    }
}

impl fmt::Debug for NamedValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<'a> IntoIterator for &'a NamedValues {
    type Item = (&'a String, &'a PropertyValue);
    type IntoIter = std::iter::Map<
        std::slice::Iter<'a, (String, PropertyValue)>,
        fn(&'a (String, PropertyValue)) -> (&'a String, &'a PropertyValue),
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|(k, v)| (k, v))
    }
}

impl IntoIterator for NamedValues {
    type Item = (String, PropertyValue);
    type IntoIter = std::vec::IntoIter<(String, PropertyValue)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl FromIterator<(String, PropertyValue)> for NamedValues {
    fn from_iter<I: IntoIterator<Item = (String, PropertyValue)>>(iter: I) -> Self {
        // Later values win, as in a map.
        let mut all: Vec<(String, PropertyValue)> = iter.into_iter().collect();
        all.reverse();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all.dedup_by(|a, b| a.0 == b.0);
        all.shrink_to_fit();
        Self(all)
    }
}

impl From<BTreeMap<String, PropertyValue>> for NamedValues {
    fn from(map: BTreeMap<String, PropertyValue>) -> Self {
        let mut all: Vec<(String, PropertyValue)> = map.into_iter().collect();
        all.shrink_to_fit();
        Self(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acts_like_a_sorted_map() {
        let mut m = NamedValues::new();
        assert_eq!(m.insert("b".into(), PropertyValue::Bool(true)), None);
        assert_eq!(m.insert("a".into(), PropertyValue::Number(1.0)), None);
        assert_eq!(m.insert("c".into(), PropertyValue::Number(3.0)), None);
        assert_eq!(m.insert("a".into(), PropertyValue::Number(2.0)), Some(PropertyValue::Number(1.0)));
        assert_eq!(m.keys().map(String::as_str).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(m.get("a"), Some(&PropertyValue::Number(2.0)));
        assert!(m.contains_key("c") && !m.contains_key("d"));
        assert_eq!(m.from_name("b").count(), 2);
        assert_eq!(m.remove("b"), Some(PropertyValue::Bool(true)));
        assert_eq!(m.remove("b"), None);
        assert_eq!(m.len(), 2);
        let map = m.to_map();
        assert_eq!(NamedValues::from(map.clone()), m);
        assert_eq!(format!("{m:?}"), format!("{map:?}"));
        // Later values win, as in a map.
        let collected: NamedValues =
            [("x".to_owned(), PropertyValue::Bool(false)), ("x".to_owned(), PropertyValue::Bool(true))]
                .into_iter()
                .collect();
        assert_eq!(collected.get("x"), Some(&PropertyValue::Bool(true)));
        assert_eq!(collected.len(), 1);
    }
}
