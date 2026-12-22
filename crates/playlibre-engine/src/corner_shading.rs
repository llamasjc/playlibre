//! Darker creases and corners (SSAO) for about half the work.
//!
//! Bevy looks around every pixel of the view, 18 times each, then smooths
//! the result over its neighbours. That was the costliest effect on the
//! graphics card at the top quality levels. These two shaders take the place
//! of Bevy's: every other pixel is looked at, as on a chessboard, and the
//! smoothing fills in the pixels between from their neighbours on the same
//! surface. The sky, which has no corners, is skipped.

use bevy::prelude::*;

pub(crate) fn build(app: &mut App) {
    if cfg!(target_arch = "wasm32") {
        return;
    }
    let shaders = app.world().resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>();
    let swap = |path: &str, source: &'static [u8]| {
        shaders.insert_asset(std::path::PathBuf::new(), std::path::Path::new(path), source);
    };
    swap("bevy_pbr/ssao/ssao.wesl", include_bytes!("corner_shading.wesl"));
    swap("bevy_pbr/ssao/spatial_denoise.wesl", include_bytes!("corner_smoothing.wesl"));
}

#[cfg(test)]
mod tests {
    use bevy::camera::{CameraProjection, PerspectiveProjection};
    use bevy::math::{Vec2, Vec3, Vec4};
    use bevy::prelude::default;

    /// The pixel the shader looks at for a place in its 8 by 8 group.
    fn traced(local: (u32, u32)) -> Option<(u32, u32)> {
        (local.1 < 4).then(|| (local.0, local.1 * 2 + (local.0 & 1)))
    }

    #[test]
    fn each_group_looks_at_every_other_pixel_once() {
        let mut seen = std::collections::HashSet::new();
        for y in 0..8 {
            for x in 0..8 {
                if let Some(at) = traced((x, y)) {
                    assert!(at.0 < 8 && at.1 < 8 && (at.0 + at.1) % 2 == 0, "{at:?}");
                    assert!(seen.insert(at), "{at:?} twice");
                }
            }
        }
        assert_eq!(seen.len(), 32);
        let shader = include_str!("corner_shading.wesl");
        assert!(shader.contains("vec2<u32>(local_id.x, local_id.y * 2u + (local_id.x & 1u))"));
    }

    #[test]
    fn the_short_way_back_from_a_depth_matches_the_whole_matrix() {
        let mut lens =
            PerspectiveProjection { fov: 1.2, aspect_ratio: 16.0 / 9.0, ..default() }.get_clip_from_view();
        // Smoothing over time shifts the lens by part of a pixel.
        lens.z_axis.x += 0.0007;
        lens.z_axis.y -= 0.0004;
        let back = lens.inverse();
        for at in [Vec3::new(3.0, -2.0, -8.0), Vec3::new(-90.0, 40.0, -350.0), Vec3::new(0.0, 0.1, -0.5)] {
            let clip = lens * at.extend(1.0);
            let (xy, depth) = (Vec2::new(clip.x, clip.y) / clip.w, clip.z / clip.w);
            let whole = back * Vec4::new(xy.x, xy.y, depth, 1.0);
            let whole = whole.truncate() / whole.w;
            let across = xy * Vec2::new(back.x_axis.x, back.y_axis.y) + back.w_axis.truncate().truncate();
            let short = across.extend(back.w_axis.z) / (depth * back.z_axis.w);
            assert!(short.distance(whole) < 0.001 * at.length(), "{short} {whole}");
            assert!(short.distance(at) < 0.002 * at.length(), "{short} {at}");
        }
    }
}
