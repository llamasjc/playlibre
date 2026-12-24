//! A gradient's number and colour sequences. The tree's own properties hold
//! the first and last values; the whole sequence is kept beside them by the
//! name scripts use, as text (see [`RICH_ATTRIBUTE`]).

use crate::{ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, RICH_ATTRIBUTE};

/// The property holding the first value of sequence `key`, and the one
/// holding its last.
pub fn sequence_ends(class: ClassKind, key: &str) -> Option<(Property, Property)> {
    use ClassKind as C;
    Some(match (class, key) {
        (C::UIGradient, "Transparency") => (Property::GradientTransparency0, Property::GradientTransparency1),
        (C::UIGradient, "Color") => (Property::GradientColor0, Property::GradientColor1),
        _ => return None,
    })
}

fn kept_points<const N: usize>(tree: &InstanceTree, id: InstanceId, key: &str, kind: &str) -> Vec<[f32; N]> {
    let Ok(Some(PropertyValue::String(text))) = tree.get_extra(id, key) else { return Vec::new() };
    let Some(text) = text.strip_prefix(RICH_ATTRIBUTE).and_then(|t| t.strip_prefix(kind)) else {
        return Vec::new();
    };
    let numbers: Vec<f32> = text.split_whitespace().filter_map(|w| w.parse().ok()).collect();
    let mut points: Vec<[f32; N]> = numbers.chunks_exact(N).filter_map(|c| c.try_into().ok()).collect();
    if points.len() < 2 || points.iter().flatten().any(|n| !n.is_finite()) {
        return Vec::new();
    }
    points.sort_by(|a, b| a[0].total_cmp(&b[0]));
    points
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-3 * a.abs().max(1.0)
}

/// A number sequence kept on `id` whatever its property holds.
pub fn kept_numbers(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<Vec<(f32, f32)>> {
    let points = kept_points::<2>(tree, id, key, "NumberSequence ");
    (!points.is_empty()).then(|| points.into_iter().map(|[t, v]| (t, v)).collect())
}

/// Whether the property was changed on its own after its sequence was kept.
fn outdated<T: Copy>(
    tree: &InstanceTree,
    id: InstanceId,
    key: &str,
    points: &[(f32, T)],
    same: impl Fn(Property, T) -> bool,
) -> bool {
    let Some((first, last)) = tree.class(id).ok().and_then(|c| sequence_ends(c, key)) else { return true };
    let (Some(a), Some(b)) = (points.first(), points.last()) else { return true };
    if same(first, a.1) && same(last, b.1) {
        return false;
    }
    // Gradients in older saved places have only the sequence.
    let untouched = |p| tree.class(id).ok().and_then(|c| c.default_value(p)) == tree.get(id, p).ok();
    !(untouched(first) && untouched(last))
}

/// The number sequence `key` of `id`, when it is more than its ends say.
pub fn number_sequence(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<Vec<(f32, f32)>> {
    let points = kept_numbers(tree, id, key)?;
    let same = |p, v| near(tree.get_number(id, p).unwrap_or(0.0) as f32, v);
    (!outdated(tree, id, key, &points, same)).then_some(points)
}

/// The colour sequence `key` of `id`, when it is more than its ends say.
pub fn colour_sequence(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<Vec<(f32, Color3)>> {
    let points: Vec<(f32, Color3)> = kept_points::<4>(tree, id, key, "ColorSequence ")
        .into_iter()
        .map(|[t, r, g, b]| (t, Color3::new(r, g, b)))
        .collect();
    let same = |p, v: Color3| {
        tree.get_color(id, p).is_some_and(|c| near(c.r, v.r) && near(c.g, v.g) && near(c.b, v.b))
    };
    (!points.is_empty() && !outdated(tree, id, key, &points, same)).then_some(points)
}

pub fn numbers_text(points: &[(f32, f32)]) -> String {
    let words: Vec<String> = points.iter().map(|(t, v)| format!("{t} {v}")).collect();
    format!("{RICH_ATTRIBUTE}NumberSequence {}", words.join(" "))
}

pub fn colours_text(points: &[(f32, Color3)]) -> String {
    let words: Vec<String> = points.iter().map(|(t, c)| format!("{t} {} {} {}", c.r, c.g, c.b)).collect();
    format!("{RICH_ATTRIBUTE}ColorSequence {}", words.join(" "))
}

/// The value of a sequence at `t`.
pub fn sample<T: Copy>(points: &[(f32, T)], t: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    let after = points.partition_point(|(at, _)| *at <= t);
    let Some(&(t1, b)) = points.get(after) else { return points.last().map(|p| p.1) };
    let Some(&(t0, a)) = after.checked_sub(1).and_then(|i| points.get(i)) else { return Some(b) };
    Some(mix(a, b, (t - t0) / (t1 - t0).max(1e-6)))
}

pub fn number_at(points: &[(f32, f32)], t: f32) -> f32 {
    sample(points, t, |a, b, k| a + (b - a) * k).unwrap_or(0.0)
}

pub fn colour_at(points: &[(f32, Color3)], t: f32) -> Color3 {
    sample(points, t, |a, b, k| a.lerp(b, k)).unwrap_or(Color3::WHITE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gradient_keeps_its_middle_colours() {
        let mut tree = InstanceTree::new();
        let g = tree.create(ClassKind::UIGradient, "G").unwrap();
        let (red, green, blue) =
            (Color3::new(1.0, 0.0, 0.0), Color3::new(0.0, 1.0, 0.0), Color3::new(0.0, 0.0, 1.0));
        let points = [(0.0, red), (0.5, green), (1.0, blue)];
        tree.set(g, Property::GradientColor0, PropertyValue::Color3(red)).unwrap();
        tree.set(g, Property::GradientColor1, PropertyValue::Color3(blue)).unwrap();
        tree.set_extra(g, "Color", Some(PropertyValue::String(colours_text(&points)))).unwrap();
        let kept = [(0.0, 1.0), (0.5, 4.0), (1.0, 0.0)];
        assert_eq!([0.0, 0.25, 0.5, 0.75, 1.0].map(|t| number_at(&kept, t)), [1.0, 2.5, 4.0, 2.0, 0.0]);
        assert_eq!(colour_at(&colour_sequence(&tree, g, "Color").unwrap(), 0.5), green);
        tree.set(g, Property::GradientColor1, PropertyValue::Color3(red)).unwrap();
        assert_eq!(colour_sequence(&tree, g, "Color"), None);
    }
}
