use bevy::prelude::*;
use bevy::shader::{Shader, Source};

const MARK: &str = "fn fetch_directional_shadow(";
const END: &str = "        }\n    }\n    return shadow;\n}";
const FADED: &str = "        }\n    }\n    let last = (*light).cascades[(*light).num_cascades - 1u].far_bound;\n    return mix(shadow, 1.0, smoothstep(0.6 * last, last, -view_z));\n}";

pub(crate) struct ShadowFadePlugin;

impl Plugin for ShadowFadePlugin {
    fn build(&self, app: &mut App) {
        if app.world().get_resource::<Assets<Shader>>().is_none() {
            return;
        }
        app.add_systems(Update, fade);
    }
}

fn fade(mut shaders: ResMut<Assets<Shader>>, mut done: Local<bool>) {
    if *done {
        return;
    }
    let found: Vec<AssetId<Shader>> = shaders
        .iter()
        .filter(|(_, s)| matches!(&s.source, Source::Wesl(t) | Source::Wgsl(t) if t.contains(MARK)))
        .map(|(id, _)| id)
        .collect();
    for id in found {
        *done = true;
        let Some(mut shader) = shaders.get_mut(id) else { continue };
        let (Source::Wesl(text) | Source::Wgsl(text)) = &mut shader.source else { continue };
        if text.contains(END) {
            *text = text.replace(END, FADED).into();
        }
    }
}
