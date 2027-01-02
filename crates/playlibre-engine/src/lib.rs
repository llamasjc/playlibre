//! PlayLibre's game loop.
//!
//! The pure parts ([`physics`], [`character`], [`session`]) work on an
//! [`InstanceTree`](playlibre_instance::InstanceTree) and are tested without
//! a window. The [`view`] module plugs them into Bevy: it mirrors parts onto
//! entities, draws them, and provides the play and fly cameras.

#[cfg(feature = "view")]
pub mod again;
#[cfg(feature = "view")]
mod ahead;
#[cfg(feature = "view")]
mod along;
pub mod animate;
#[cfg(feature = "view")]
pub mod aside;
#[cfg(all(
    feature = "view",
    any(
        all(target_arch = "aarch64", any(target_os = "android", target_os = "ios")),
        all(test, target_arch = "x86_64")
    )
))]
mod astc;
#[cfg(feature = "view")]
pub mod audio;
#[cfg(feature = "view")]
mod bc;
mod beat;
#[cfg(feature = "view")]
pub mod between;
#[cfg(feature = "view")]
mod bevy_shaders;
#[cfg(feature = "view")]
mod blobs;
pub mod breaking;
pub mod camera;
pub mod character;
pub mod chat;
mod chunks;
#[cfg(feature = "view")]
mod clothes;
#[cfg(feature = "view")]
pub mod clouds;
#[cfg(feature = "view")]
mod clusters;
pub mod coedit;
pub mod collision_shapes;
#[cfg(feature = "view")]
pub mod colour_filter;
pub mod devices;
#[cfg(feature = "view")]
pub mod effects;
#[cfg(feature = "view")]
mod etc;
#[cfg(feature = "view")]
mod far;
#[cfg(feature = "view")]
mod finish;
#[cfg(feature = "view")]
mod grass;
#[cfg(feature = "view")]
mod highlights;
#[cfg(feature = "view")]
mod hills;
pub mod hinge;
mod kept_joints;
pub mod labels;
mod lane;
#[cfg(feature = "view")]
mod light_shaders;
mod lost;
pub mod mesh_files;
#[cfg(feature = "view")]
pub mod mixer;
pub mod movers;
#[cfg(feature = "view")]
mod moving;
#[cfg(feature = "view")]
mod near_first;
pub mod net;
pub mod npc;
#[cfg(feature = "view")]
pub mod occlusion;
#[cfg(feature = "view")]
pub mod offload;
#[cfg(all(feature = "view", any(not(target_arch = "wasm32"), target_feature = "atomics")))]
pub mod overlap;
mod own;
#[cfg(feature = "view")]
mod part_changes;
pub mod physics;
#[cfg(feature = "view")]
pub mod picture_stream;
pub mod pictures;
#[cfg(feature = "view")]
pub mod pipelines;
#[cfg(feature = "view")]
mod ready;
#[cfg(feature = "view")]
mod rehearse;
mod rep;
pub mod replay;
mod rewind;
mod ride;
mod rigid;
#[cfg(feature = "view")]
mod schedules;
pub mod seat;
#[cfg(feature = "view")]
pub mod seen;
pub mod sensors;
pub mod session;
#[cfg(feature = "view")]
mod shadow_hold;
#[cfg(feature = "view")]
pub mod skins;
#[cfg(feature = "view")]
mod sky;
#[cfg(feature = "view")]
pub mod sky_pictures;
mod smooth;
mod snap;
#[cfg(feature = "view")]
pub mod sound_effects;
#[cfg(feature = "view")]
pub mod sounds;
#[cfg(feature = "view")]
pub mod speakers;
#[cfg(feature = "view")]
mod sprites;
#[cfg(feature = "view")]
pub mod sun_rays;
#[cfg(feature = "view")]
mod surfaces;
#[cfg(feature = "view")]
mod terrain_view;
pub mod thin;
#[cfg(feature = "view")]
mod tint;
#[cfg(feature = "view")]
mod vertex_order;
#[cfg(feature = "view")]
pub mod video;
#[cfg(feature = "view")]
pub mod view;
#[cfg(feature = "view")]
pub mod view_effects;
pub mod voice;
pub mod weather;
pub mod weld;
pub mod wind;
#[cfg(feature = "view")]
mod worn;

pub use character::{Character, CharacterInput};
pub use net::{SharedInstance, SharedValue};
pub use session::{Blast, FrameTimes, LogEntry, LogLevel, PlaySession};

pub static MEMORY_LOW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub(crate) fn memory_low() -> u32 {
    MEMORY_LOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// `x` held between `lo` and `hi`, never panicking as `clamp` does: limits
/// come from games (a NaN, or a lower limit above the upper one), and a game
/// mustn't stop over them. A NaN limit holds nothing back on that side, and
/// limits the wrong way round are swapped.
pub(crate) fn clamp_lenient<T: num_like::Float>(x: T, lo: T, hi: T) -> T {
    let (lo, hi) = if lo > hi { (hi, lo) } else { (lo, hi) };
    let x = if !lo.is_nan() && x < lo { lo } else { x };
    if !hi.is_nan() && x > hi { hi } else { x }
}

mod num_like {
    pub trait Float: Copy + PartialOrd {
        fn is_nan(self) -> bool;
    }
    impl Float for f32 {
        fn is_nan(self) -> bool {
            f32::is_nan(self)
        }
    }
    impl Float for f64 {
        fn is_nan(self) -> bool {
            f64::is_nan(self)
        }
    }
}
