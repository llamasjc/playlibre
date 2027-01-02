//! Drawing the 3D view with fewer pixels than the screen has, on phones,
//! tablets, in browsers and without a graphics card (see
//! [`GraphicsQuality::render_density`]).
//!
//! The 3D camera then draws into a picture the shape of the window but
//! smaller, which the UI lays under itself stretched to fill the 3D view.
//! Menus and text are drawn at the screen's own sharpness on top. The
//! picture's points are the window's points, so the 3D camera turns a tap
//! into a ray (and a part into a place on screen) as it does when it draws
//! straight to the window.

use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureFormat};
use bevy::window::PrimaryWindow;
use bevy_egui::PrimaryEguiContext;
use playlibre_engine::view::{CameraRig, GraphicsQuality};

/// How the 3D view is drawn this frame.
#[derive(Resource, Default)]
pub struct RenderScale {
    /// The picture the 3D view is drawn into, while it draws with fewer
    /// pixels than the window has.
    pub image: Option<Handle<Image>>,
    /// Pixels for each point of the window, for the 3D camera's viewport.
    pub pixels_per_point: f32,
    picture: Option<Handle<Image>>,
    last_share: f32,
    covered: bool,
    pub fit: Option<f32>,
    pub lowest: f32,
}

#[derive(Clone, Copy)]
pub struct Fit {
    pub scale: f32,
    pub floor: f32,
    since: f32,
    fast_for: f32,
    wait: f32,
    since_climb: Option<f32>,
}

impl Default for Fit {
    fn default() -> Self {
        Self {
            scale: 1.0,
            floor: Self::LOWEST,
            since: 0.0,
            fast_for: 0.0,
            wait: Self::WAIT,
            since_climb: None,
        }
    }
}

#[allow(dead_code)]
impl Fit {
    pub const LOWEST: f32 = 0.5;
    const STEP: f32 = 0.05;
    const WAIT: f32 = 2.0;
    const WAIT_MAX: f32 = 30.0;

    pub fn frame(&mut self, dt: f32, draw: f32, ready: f32, goal: f32) -> bool {
        self.since += dt;
        if let Some(t) = &mut self.since_climb {
            *t += dt;
            if *t > 60.0 {
                self.wait = Self::WAIT;
                self.since_climb = None;
            }
        }
        let s = self.scale;
        let up = (s + Self::STEP).min(1.0);
        let room = draw * (up / s).powi(2) < goal * 0.7;
        self.fast_for = if room { self.fast_for + dt } else { 0.0 };
        if self.since < 0.5 {
            return false;
        }
        if self.holding(draw, ready, goal) {
            let most = if draw > goal * 1.5 { 0.2 } else { 0.1 };
            let to = round(s * (goal * 0.75 / draw).sqrt());
            self.scale = to.min(s - Self::STEP).max(s - most).max(self.floor);
            if self.since_climb.is_some_and(|t| t < 10.0) {
                self.wait = (self.wait * 2.0).min(Self::WAIT_MAX);
            }
            self.since_climb = None;
        } else if self.fast_for > self.wait && s < 1.0 {
            self.scale = round(up);
            self.since_climb = Some(0.0);
        } else {
            return false;
        }
        self.since = 0.0;
        self.fast_for = 0.0;
        true
    }

    pub fn holding(&self, draw: f32, ready: f32, goal: f32) -> bool {
        draw > ready && draw > goal * 0.9 && self.scale > self.floor + 0.01
    }
}

fn round(scale: f32) -> f32 {
    (scale * 20.0).round() / 20.0
}

/// The share of the window's pixels the 3D view draws, for a window of
/// `scale_factor` pixels a point: 1 is all of them.
pub fn share(density: Option<f32>, scale_factor: f32) -> f32 {
    match density {
        Some(d) if scale_factor > 0.0 => (d / scale_factor).clamp(0.2, 1.0),
        _ => 1.0,
    }
}

/// Picks how the 3D view is drawn, and points the 3D camera there.
#[allow(clippy::type_complexity)]
pub fn apply(
    mut commands: Commands,
    mut scale: ResMut<RenderScale>,
    mut quality: Option<ResMut<GraphicsQuality>>,
    window: Query<&Window, With<PrimaryWindow>>,
    mut images: ResMut<Assets<Image>>,
    mut world_cameras: Query<(Entity, &mut Camera), (With<CameraRig>, Without<PrimaryEguiContext>)>,
    mut ui_cameras: Query<&mut Camera, With<PrimaryEguiContext>>,
) {
    let Ok(window) = window.single() else { return };
    let ppp = window.scale_factor();
    scale.pixels_per_point = ppp;
    let base = quality.as_ref().map_or(1.0, |q| share(q.render_density(), ppp) * q.render_share());
    let lowest = quality.as_ref().map_or(0.0, |q| q.lowest_density() / ppp).min(1.0);
    scale.lowest = (lowest / base).min(1.0);
    let share = (base * scale.fit.unwrap_or(1.0)).max(lowest);
    let size = UVec2::new(
        ((window.physical_width() as f32 * share).ceil() as u32).max(1),
        ((window.physical_height() as f32 * share).ceil() as u32).max(1),
    );
    // Phones always draw through the picture, even at every pixel: it is
    // what clears the strip beside a notch, outside the 3D view.
    let phone = quality.as_ref().is_some_and(|q| q.is_phone());
    let scaled = (share < 0.99 || phone) && window.physical_width() > 0;
    let was = scale.image.is_some();
    if scaled {
        let picture = match scale.picture.clone() {
            Some(handle) if images.contains(&handle) => handle,
            _ => {
                let mut image =
                    Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
                image.sampler = bevy::image::ImageSampler::linear();
                let handle = images.add(image);
                scale.picture = Some(handle.clone());
                handle
            }
        };
        let fits = images.get(&picture).is_some_and(|i| {
            i.texture_descriptor.size.width == size.x && i.texture_descriptor.size.height == size.y
        });
        if !fits && let Some(mut image) = images.get_mut(&picture) {
            image.resize(Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 });
        }
        scale.image = Some(picture);
    } else {
        scale.image = None;
    }
    if let Some(q) = quality.as_mut() {
        let upscaled = scaled && share < 0.99;
        if q.upscaled() != upscaled {
            q.set_upscaled(upscaled);
        }
    }
    let changed = was != scaled || (scaled && scale.last_share != ppp * share);
    scale.last_share = ppp * share;
    if scaled {
        // The picture's points are the window's points.
        scale.pixels_per_point = ppp * share;
    }
    let target_size =
        if scaled { size } else { UVec2::new(window.physical_width(), window.physical_height()) };
    for (_, mut camera) in &mut world_cameras {
        if let Some(viewport) = camera.viewport.as_mut() {
            let at = viewport.physical_position.min(target_size.saturating_sub(UVec2::ONE));
            let fit = viewport.physical_size.min(target_size - at).max(UVec2::ONE);
            if viewport.physical_position != at || viewport.physical_size != fit {
                viewport.physical_position = at;
                viewport.physical_size = fit;
            }
        }
    }
    let covered = world_cameras.iter().all(|(_, c)| !c.is_active);
    if !changed && covered == scale.covered {
        return;
    }
    scale.covered = covered;
    if changed {
        let target = match &scale.image {
            Some(handle) => {
                RenderTarget::Image(ImageRenderTarget { handle: handle.clone(), scale_factor: ppp * share })
            }
            None => RenderTarget::Window(bevy::window::WindowRef::Primary),
        };
        for (camera, _) in &world_cameras {
            commands.entity(camera).insert(target.clone());
        }
    }
    let clear = if scale.image.is_some() || covered {
        ClearColorConfig::Custom(Color::BLACK)
    } else {
        ClearColorConfig::None
    };
    for mut camera in &mut ui_cameras {
        if let bevy::camera::CameraOutputMode::Write { clear_color, .. } = &mut camera.output_mode {
            *clear_color = clear;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_draw_the_3d_view_with_fewer_pixels() {
        // A computer draws every pixel.
        assert_eq!(share(None, 2.0), 1.0);
        // A phone with three pixels a point draws half of them at 1.5.
        assert!((share(Some(1.5), 3.0) - 0.5).abs() < 1e-6);
        // A slow phone at the lowest level goes below a pixel a point.
        assert!((share(Some(0.7), 3.5) - 0.2).abs() < 1e-6);
        // Never more than the screen has, nor so few it looks smeared.
        assert_eq!(share(Some(2.0), 1.0), 1.0);
        assert_eq!(share(Some(0.5), 4.0), 0.2);
    }

    #[test]
    fn fewer_pixels_while_the_card_is_slow() {
        let goal = 1.0 / 60.0;
        let mut fit = Fit::default();
        let draw = |fit: &Fit, full: f32| full * fit.scale * fit.scale;
        for _ in 0..600 {
            let d = draw(&fit, 0.025);
            fit.frame(goal, d, 0.005, goal);
        }
        assert!(fit.scale < 1.0 && fit.scale >= Fit::LOWEST);
        assert!(draw(&fit, 0.025) < goal * 0.9);
        let settled = fit.scale;
        for _ in 0..600 {
            let d = draw(&fit, 0.025);
            fit.frame(goal, d, 0.005, goal);
        }
        assert_eq!(fit.scale, settled);
        for _ in 0..3000 {
            let d = draw(&fit, 0.008);
            fit.frame(goal, d, 0.005, goal);
        }
        assert_eq!(fit.scale, 1.0);
        let mut busy = Fit::default();
        for _ in 0..600 {
            busy.frame(goal, 0.02, 0.03, goal);
        }
        assert_eq!(busy.scale, 1.0);
        let mut slow = Fit::default();
        for _ in 0..600 {
            slow.frame(goal, 0.2, 0.005, goal);
        }
        assert_eq!(slow.scale, Fit::LOWEST);
        assert!(!slow.holding(0.2, 0.005, goal));
    }

    #[test]
    fn waits_longer_to_climb_after_a_climb_was_too_much() {
        let goal = 1.0 / 60.0;
        let mut fit = Fit { scale: 0.9, ..Fit::default() };
        let mut climb = |fit: &mut Fit| {
            let mut t = 0.0;
            let from = fit.scale;
            while fit.scale <= from {
                fit.frame(goal, 0.005, 0.004, goal);
                t += goal;
            }
            t
        };
        let first = climb(&mut fit);
        fit.frame(1.0, 0.02, 0.004, goal);
        assert!(fit.scale < 0.95);
        let second = climb(&mut fit);
        assert!(second > first * 1.8);
        let mut floored = Fit { floor: 0.8, ..Fit::default() };
        for _ in 0..600 {
            floored.frame(goal, 0.05, 0.004, goal);
        }
        assert_eq!(floored.scale, 0.8);
        assert!(!floored.holding(0.05, 0.004, goal));
    }

    /// Taking over the size a tiling window manager gave the window comes with
    /// no message. The 3D view and the menus share one picture, so a camera
    /// left at the old size made the drawing fail and the app close.
    #[test]
    fn cameras_follow_the_window_without_a_resize_message() {
        let mut app = App::new();
        app.add_message::<bevy::window::WindowResized>()
            .add_message::<bevy::window::WindowCreated>()
            .add_message::<bevy::window::WindowScaleFactorChanged>()
            .add_message::<AssetEvent<Image>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<bevy::render::texture::ManualTextureViews>()
            .add_systems(Update, bevy::render::camera::camera_system);
        let mut window = Window::default();
        window.resolution.set_physical_resolution(1916, 1040);
        let window = app.world_mut().spawn((window, PrimaryWindow)).id();
        let camera = app.world_mut().spawn(Camera3d::default()).id();
        app.update();
        let size = |app: &App| app.world().get::<Camera>(camera).unwrap().physical_target_size();
        assert_eq!(size(&app), Some(UVec2::new(1916, 1040)));

        let mut resized = app.world_mut().get_mut::<Window>(window).unwrap();
        resized.resolution.set_physical_resolution(1766, 950);
        app.update();
        assert_eq!(size(&app), Some(UVec2::new(1766, 950)));
    }
}
