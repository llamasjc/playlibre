use crate::{
    EguiContext, EguiContextSettings, EguiFullOutput, EguiGlobalSettings, EguiOutput, EguiPaintJob,
    EguiPrimitive, EguiRenderOutput, PlacedMesh, helpers, input::WindowToEguiContextMap,
};
use bevy_ecs::{
    entity::Entity,
    message::MessageWriter,
    system::{Commands, Local, Query, Res},
};
use bevy_platform::collections::HashMap;
use bevy_window::{CursorIcon, RequestRedraw};
use std::sync::Arc;

/// What `egui::Context::tessellate` does, but meshes among the shapes are
/// handed on as they are.
pub fn paint_jobs(
    ctx: &egui::Context,
    shapes: Vec<egui::epaint::ClippedShape>,
    pixels_per_point: f32,
) -> Vec<EguiPaintJob> {
    fn add(jobs: &mut Vec<EguiPaintJob>, clip_rect: egui::Rect, mesh: PlacedMesh) {
        if !mesh.mesh.is_empty() && clip_rect.is_positive() {
            jobs.push(EguiPaintJob {
                clip_rect,
                primitive: EguiPrimitive::Mesh(mesh),
            });
        }
    }
    let loosen = |loose: &mut Vec<_>, jobs: &mut Vec<EguiPaintJob>| {
        if loose.is_empty() {
            return;
        }
        for made in ctx.tessellate(std::mem::take(loose), pixels_per_point) {
            match made.primitive {
                egui::epaint::Primitive::Mesh(mesh) => add(
                    jobs,
                    made.clip_rect,
                    PlacedMesh {
                        mesh: Arc::new(mesh),
                        at: egui::Vec2::ZERO,
                    },
                ),
                egui::epaint::Primitive::Callback(callback) => jobs.push(EguiPaintJob {
                    clip_rect: made.clip_rect,
                    primitive: EguiPrimitive::Callback(callback),
                }),
            }
        }
    };
    let mut jobs = Vec::new();
    let mut loose = Vec::new();
    for shape in shapes {
        let mesh = match &shape.shape {
            egui::Shape::Noop => continue,
            egui::Shape::Mesh(mesh) => Some(PlacedMesh {
                mesh: mesh.clone(),
                at: egui::Vec2::ZERO,
            }),
            egui::Shape::Callback(callback) => {
                callback.callback.downcast_ref::<PlacedMesh>().cloned()
            }
            _ => None,
        };
        match mesh {
            Some(mesh) => {
                loosen(&mut loose, &mut jobs);
                add(&mut jobs, shape.clip_rect, mesh);
            }
            None => loose.push(shape),
        }
    }
    loosen(&mut loose, &mut jobs);
    jobs
}

/// Reads Egui output.
#[allow(clippy::too_many_arguments)]
pub fn process_output_system(
    mut commands: Commands,
    mut context_query: Query<(
        Entity,
        &mut EguiContext,
        &mut EguiFullOutput,
        &mut EguiRenderOutput,
        &mut EguiOutput,
        &EguiContextSettings,
    )>,
    #[cfg(all(feature = "manage_clipboard", not(target_os = "android")))]
    mut egui_clipboard: bevy_ecs::system::ResMut<crate::EguiClipboard>,
    mut request_redraw_writer: MessageWriter<RequestRedraw>,
    mut last_cursor_icon: Local<HashMap<Entity, egui::CursorIcon>>,
    egui_global_settings: Res<EguiGlobalSettings>,
    window_to_egui_context_map: Res<WindowToEguiContextMap>,
) {
    let mut should_request_redraw = false;

    for (entity, mut context, mut full_output, mut render_output, mut egui_output, settings) in
        context_query.iter_mut()
    {
        let ctx = context.get_mut();
        let Some(full_output) = full_output.0.take() else {
            bevy_log::error!(
                "bevy_egui pass output has not been prepared (if EguiSettings::run_manually is set to true, make sure to call egui::Context::run or egui::Context::begin_pass and egui::Context::end_pass)"
            );
            continue;
        };
        let egui::FullOutput {
            platform_output,
            shapes,
            textures_delta,
            pixels_per_point,
            viewport_output: _,
        } = full_output;
        render_output.paint_jobs = Arc::new(paint_jobs(ctx, shapes, pixels_per_point));
        render_output.moved.clear();
        render_output.textures_delta = textures_delta;
        egui_output.platform_output = platform_output;
        egui_output.pixels_per_point = pixels_per_point;

        for command in &egui_output.platform_output.commands {
            match command {
                egui::OutputCommand::CopyText(_text) =>
                {
                    #[cfg(all(feature = "manage_clipboard", not(target_os = "android")))]
                    if !_text.is_empty() {
                        egui_clipboard.set_text(_text);
                    }
                }
                egui::OutputCommand::CopyImage(_image) => {
                    #[cfg(all(feature = "manage_clipboard", not(target_os = "android")))]
                    egui_clipboard.set_image(_image);
                }
                egui::OutputCommand::OpenUrl(_url) => {
                    #[cfg(feature = "open_url")]
                    {
                        let egui::output::OpenUrl { url, new_tab } = _url;
                        let target = if *new_tab {
                            "_blank"
                        } else {
                            settings
                                .default_open_url_target
                                .as_deref()
                                .unwrap_or("_self")
                        };
                        if let Err(err) = webbrowser::open_browser_with_options(
                            webbrowser::Browser::Default,
                            url,
                            webbrowser::BrowserOptions::new().with_target_hint(target),
                        ) {
                            bevy_log::error!("Failed to open '{}': {:?}", url, err);
                        }
                    }
                }
            }
        }

        if egui_global_settings.enable_cursor_icon_updates
            && settings.enable_cursor_icon_updates
            && let Some(window_entity) = window_to_egui_context_map.context_to_window.get(&entity)
        {
            let last_cursor_icon = last_cursor_icon.entry(entity).or_default();
            if *last_cursor_icon != egui_output.platform_output.cursor_icon {
                commands
                    .entity(*window_entity)
                    .try_insert(CursorIcon::System(
                        helpers::egui_to_winit_cursor_icon(egui_output.platform_output.cursor_icon)
                            .unwrap_or(bevy_window::SystemCursorIcon::Default),
                    ));
                *last_cursor_icon = egui_output.platform_output.cursor_icon;
            }
        }

        let needs_repaint = !render_output.is_empty();
        should_request_redraw |= ctx.has_requested_repaint() && needs_repaint;
    }

    if should_request_redraw {
        request_redraw_writer.write(RequestRedraw);
    }
}
