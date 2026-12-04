//! Which new meshes the graphics card has, so a new mesh can take over from
//! what it replaces in one frame instead of leaving a hole or drawing both.

use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::mesh::RenderMesh;
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::render_asset::RenderAssets;
use bevy::render::{Render, RenderApp, RenderSystems};

type FastSet<T> = bevy::platform::collections::HashSet<T>;

#[derive(Default)]
struct Shared {
    asked: FastSet<AssetId<Mesh>>,
    ready: FastSet<AssetId<Mesh>>,
}

#[derive(Resource, Clone, Default)]
pub(crate) struct MeshesReady {
    shared: Arc<Mutex<Shared>>,
    drawn: bool,
}

impl MeshesReady {
    pub(crate) fn ask(&self, id: AssetId<Mesh>) {
        if self.drawn
            && let Ok(mut s) = self.shared.lock()
        {
            s.asked.insert(id);
        }
    }

    /// Whether `id` is ready to draw; once it says so it forgets `id`.
    pub(crate) fn take(&self, id: AssetId<Mesh>) -> bool {
        if !self.drawn {
            return true;
        }
        self.shared.lock().is_ok_and(|mut s| s.ready.remove(&id))
    }

    pub(crate) fn forget(&self, id: AssetId<Mesh>) {
        if let Ok(mut s) = self.shared.lock() {
            s.asked.remove(&id);
            s.ready.remove(&id);
        }
    }
}

fn look(ready: Res<MeshesReady>, meshes: Res<RenderAssets<RenderMesh>>, allocator: Res<MeshAllocator>) {
    let Ok(mut s) = ready.shared.lock() else { return };
    let Shared { asked, ready } = &mut *s;
    asked.retain(|id| {
        let done = meshes.get(*id).is_some() && allocator.mesh_slabs(id).is_some();
        if done {
            ready.insert(*id);
        }
        !done
    });
}

pub(crate) fn add(app: &mut App) {
    let ready = MeshesReady { drawn: true, ..default() };
    match app.get_sub_app_mut(RenderApp) {
        Some(render) => {
            render
                .insert_resource(ready.clone())
                .add_systems(Render, look.in_set(RenderSystems::QueueMeshes));
            app.insert_resource(ready);
        }
        None => {
            app.init_resource::<MeshesReady>();
        }
    }
}
