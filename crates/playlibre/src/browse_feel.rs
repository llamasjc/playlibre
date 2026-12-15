//! A phone-sized home screen driven by made-up finger moves, the way the
//! phone build feeds them in (touches, the pointer that follows the first
//! finger, and the momentum from `fling`), to check that the game lists
//! follow the finger and glide on, and to time each frame.
//!
//! `cargo test -p playlibre --lib browse_feel -- --nocapture` runs the
//! checks; `browse_frame_time` (ignored) prints frame times while flinging
//! through a long list.

use bevy_egui::egui::{self, Event, Pos2, TouchDeviceId, TouchId, TouchPhase, Vec2};
use playlibre_instance::serde_json::{self, json};

use crate::browse::Platform;
use crate::fling::{self, Fling};
use crate::menu::Menu;

/// A common phone, in points, and its pixels per point.
const SCREEN: Vec2 = Vec2::new(412.0, 892.0);
const PPP: f32 = 2.625;
const DT: f32 = 1.0 / 60.0;

pub(crate) struct Phone {
    pub ctx: egui::Context,
    pub menu: Menu,
    pub platform: Platform,
    fling: Fling,
    time: f64,
    finger: Option<Pos2>,
    queued: Vec<Event>,
    /// egui's pictures (the font atlas among them), for [`Phone::picture`].
    textures: std::collections::HashMap<egui::TextureId, egui::ColorImage>,
    last: Vec<egui::ClippedPrimitive>,
}

/// One drawn frame.
#[derive(Debug, Clone, Default)]
pub(crate) struct Frame {
    /// Building the frame (all the menus' code), in milliseconds.
    pub build_ms: f64,
    /// Turning its shapes into triangles, in milliseconds.
    pub tessellate_ms: f64,
    pub vertices: usize,
    pub page: f32,
    pub rows: Vec<(String, egui::Rect, Vec2)>,
    pub repaint: bool,
}

impl Frame {
    pub fn row(&self, name: &str) -> Option<(egui::Rect, Vec2)> {
        self.rows.iter().find(|r| r.0 == name).map(|r| (r.1, r.2))
    }
}

pub(crate) fn games(n: usize) -> Vec<playlibre_hub::GameInfo> {
    (0..n)
        .map(|i| {
            serde_json::from_value(json!({
                "game_id": format!("g{i:03}"),
                "title": format!("Made-up game number {i}"),
                "author": format!("maker{}", i % 7),
                "description": "A game to scroll past.",
                "version": 1,
                "plays": 1000 - i,
                "size": 1000,
                "updated_secs_ago": 60,
                "playing": (i * 7) % 40,
            }))
            .unwrap()
        })
        .collect()
}

impl Phone {
    pub fn new(published: usize) -> Self {
        let ctx = egui::Context::default();
        let mut platform = Platform::default();
        let official = ["Obby", "Racing", "Swords"]
            .iter()
            .map(|n| {
                serde_json::from_value(json!({"name": n, "about": "A starter game.", "hash": "x", "size": 1}))
                    .unwrap()
            })
            .collect();
        let games = games(published);
        let ids: Vec<String> = games.iter().take(12).map(|g| g.game_id.clone()).collect();
        platform.fake_lists(games, official);
        platform.social.charts.charts =
            vec![playlibre_hub::Chart { id: "popular".into(), title: "Popular".into(), game_ids: ids }];
        platform.social.friends.friends = (0..8)
            .map(|i| {
                serde_json::from_value(json!({
                    "player_id": format!("p{i}"),
                    "name": format!("friend{i}"),
                    "look": null,
                    "online": i % 2 == 0,
                    "game": null,
                    "game_id": null,
                    "server": null,
                    "last_online_secs_ago": 30,
                }))
                .unwrap()
            })
            .collect();
        let mut menu = Menu::default();
        menu.open = true;
        let mut phone = Self {
            ctx,
            menu,
            platform,
            fling: Fling::default(),
            time: 10.0,
            finger: None,
            queued: Vec::new(),
            textures: Default::default(),
            last: Vec::new(),
        };
        // Fonts go in on the first frame and are used from the next; the
        // page slides in over its first quarter second.
        crate::theme::install(&phone.ctx);
        crate::theme::fingers(&phone.ctx);
        // egui lets lists be dragged once it has seen a touch screen; a
        // phone has always been touched before anyone scrolls.
        phone.touch(TouchPhase::Start, Pos2::new(5.0, 5.0));
        phone.touch(TouchPhase::Cancel, Pos2::new(5.0, 5.0));
        for _ in 0..40 {
            phone.frame();
        }
        phone
    }

    fn touch(&mut self, phase: TouchPhase, pos: Pos2) {
        self.queued.push(Event::Touch {
            device_id: TouchDeviceId(0),
            id: TouchId(1),
            phase,
            pos,
            force: None,
        });
    }

    /// A finger comes down at `pos` (as bevy_egui reports it).
    pub fn down(&mut self, pos: Pos2) {
        self.touch(TouchPhase::Start, pos);
        self.queued.push(Event::PointerMoved(pos));
        self.queued.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        self.finger = Some(pos);
    }

    pub fn move_to(&mut self, pos: Pos2) {
        self.touch(TouchPhase::Move, pos);
        self.queued.push(Event::PointerMoved(pos));
        self.finger = Some(pos);
    }

    pub fn up(&mut self) {
        let pos = self.finger.take().unwrap();
        self.touch(TouchPhase::End, pos);
        self.queued.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        self.queued.push(Event::PointerGone);
    }

    pub fn frame(&mut self) -> Frame {
        let mut events = std::mem::take(&mut self.queued);
        fling::feed(&mut self.fling, &mut events, &self.ctx, self.time, DT, true);
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(self.time),
            predicted_dt: DT,
            events,
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(PPP);
        crate::hub_home::SEEN.with(|s| s.borrow_mut().clear());
        let began = std::time::Instant::now();
        let (menu, platform) = (&mut self.menu, &mut self.platform);
        self.ctx.begin_pass(raw);
        menu.show(&self.ctx, platform);
        let out = self.ctx.end_pass();
        let built = began.elapsed();
        let began = std::time::Instant::now();
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let tessellated = began.elapsed();
        for (id, delta) in out.textures_delta.set.iter().flat_map(|(id, d)| d.iter().map(move |d| (id, d))) {
            let egui::ImageData::Color(image) = &delta.image;
            match delta.pos {
                None => {
                    self.textures.insert(*id, (**image).clone());
                }
                Some([x0, y0]) => {
                    if let Some(whole) = self.textures.get_mut(id) {
                        for y in 0..image.size[1] {
                            for x in 0..image.size[0] {
                                whole.pixels[(y0 + y) * whole.size[0] + x0 + x] =
                                    image.pixels[y * image.size[0] + x];
                            }
                        }
                    }
                }
            }
        }
        self.time += DT as f64;
        let vertices = prims
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                _ => 0,
            })
            .sum();
        self.last = prims;
        let rows = crate::hub_home::SEEN.with(|s| s.borrow().clone());
        let page = rows.iter().find(|r| r.0 == "page").map_or(0.0, |r| r.2.y);
        let repaint = out
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|v| v.repaint_delay < std::time::Duration::from_millis(20));
        Frame {
            build_ms: built.as_secs_f64() * 1e3,
            tessellate_ms: tessellated.as_secs_f64() * 1e3,
            vertices,
            page,
            rows,
            repaint,
        }
    }

    /// The last frame as RGBA pixels, drawn on the computer's processor:
    /// its width, height and pixels.
    pub fn picture(&self) -> (usize, usize, Vec<u8>) {
        let (w, h) = ((SCREEN.x * PPP) as usize, (SCREEN.y * PPP) as usize);
        let mut px = vec![[0.0f32; 4]; w * h];
        for clipped in &self.last {
            let egui::epaint::Primitive::Mesh(mesh) = &clipped.primitive else { continue };
            let tex = self.textures.get(&mesh.texture_id);
            let c = clipped.clip_rect;
            let (cx0, cy0) = ((c.min.x * PPP).max(0.0) as i64, (c.min.y * PPP).max(0.0) as i64);
            let (cx1, cy1) = (
                ((c.max.x * PPP).ceil() as i64).min(w as i64),
                ((c.max.y * PPP).ceil() as i64).min(h as i64),
            );
            for tri in mesh.indices.chunks(3) {
                let v = [
                    &mesh.vertices[tri[0] as usize],
                    &mesh.vertices[tri[1] as usize],
                    &mesh.vertices[tri[2] as usize],
                ];
                let p: Vec<Pos2> = v.iter().map(|v| Pos2::new(v.pos.x * PPP, v.pos.y * PPP)).collect();
                let area = (p[1] - p[0]).x * (p[2] - p[0]).y - (p[1] - p[0]).y * (p[2] - p[0]).x;
                if area.abs() < 1e-6 {
                    continue;
                }
                let x0 = (p.iter().map(|p| p.x).fold(f32::MAX, f32::min).floor() as i64).max(cx0);
                let x1 = (p.iter().map(|p| p.x).fold(f32::MIN, f32::max).ceil() as i64).min(cx1);
                let y0 = (p.iter().map(|p| p.y).fold(f32::MAX, f32::min).floor() as i64).max(cy0);
                let y1 = (p.iter().map(|p| p.y).fold(f32::MIN, f32::max).ceil() as i64).min(cy1);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let q = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                        let edge = |a: Pos2, b: Pos2| (b - a).x * (q - a).y - (b - a).y * (q - a).x;
                        let (w0, w1, w2) =
                            (edge(p[1], p[2]) / area, edge(p[2], p[0]) / area, edge(p[0], p[1]) / area);
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let mix = |f: &dyn Fn(&egui::epaint::Vertex) -> f32| {
                            w0 * f(v[0]) + w1 * f(v[1]) + w2 * f(v[2])
                        };
                        let mut src = [0.0f32; 4];
                        for (i, s) in src.iter_mut().enumerate() {
                            *s = mix(&|v| v.color.to_array()[i] as f32 / 255.0);
                        }
                        if let Some(t) = tex {
                            let (u, vv) = (mix(&|v| v.uv.x), mix(&|v| v.uv.y));
                            let tx = ((u * t.size[0] as f32) as usize).min(t.size[0] - 1);
                            let ty = ((vv * t.size[1] as f32) as usize).min(t.size[1] - 1);
                            let tc = t.pixels[ty * t.size[0] + tx].to_array();
                            for i in 0..4 {
                                src[i] *= tc[i] as f32 / 255.0;
                            }
                        }
                        let d = &mut px[y as usize * w + x as usize];
                        for i in 0..4 {
                            d[i] = src[i] + d[i] * (1.0 - src[3]);
                        }
                    }
                }
            }
        }
        let bytes = px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        (w, h, bytes)
    }

    /// Drags a finger from `from` by `by` over `frames` frames at an even
    /// speed, lifting it at the end. Returns each frame.
    pub fn swipe(&mut self, from: Pos2, by: Vec2, frames: usize) -> Vec<Frame> {
        self.swipe_and_hold(from, by, frames, 0)
    }

    /// As [`Self::swipe`], holding the finger still for `hold` frames
    /// before lifting it.
    pub fn swipe_and_hold(&mut self, from: Pos2, by: Vec2, frames: usize, hold: usize) -> Vec<Frame> {
        let mut out = Vec::new();
        self.down(from);
        out.push(self.frame());
        for i in 1..=frames {
            self.move_to(from + by * (i as f32 / frames as f32));
            out.push(self.frame());
        }
        for _ in 0..hold {
            out.push(self.frame());
        }
        self.up();
        out.push(self.frame());
        out
    }
}

/// Middle of the named row's game pictures, from the last frame.
fn row_point(phone: &mut Phone, name: &str) -> Pos2 {
    let f = phone.frame();
    let (rect, _) = f.row(name).unwrap_or_else(|| panic!("no {name} row in {:?}", f.rows));
    // Tiles are 214 tall, pictures their top 150.
    Pos2::new(rect.center().x, rect.min.y + 75.0)
}

#[test]
fn dragging_up_over_a_row_of_games_scrolls_the_page() {
    let mut phone = Phone::new(40);
    let at = row_point(&mut phone, "recommended-row");
    let before = phone.frame();
    // Held still before lifting, so no glide: the page should follow the
    // finger, less the few points it moves before it counts as a drag.
    let frames = phone.swipe_and_hold(at, Vec2::new(4.0, -200.0), 40, 10);
    let mut last = phone.frame();
    for _ in 0..30 {
        last = phone.frame();
    }
    let moved = last.page - before.page;
    let row = last.row("recommended-row").map_or(0.0, |r| r.1.x);
    eprintln!("page moved {moved:.1} for a 200 pt drag; row moved sideways {row:.1}");
    let _ = frames;
    assert!((180.0..=202.0).contains(&moved), "page moved {moved}");
    assert!(row.abs() < 2.0, "row moved {row}");
}

#[test]
fn dragging_sideways_over_a_row_scrolls_the_row_not_the_page() {
    let mut phone = Phone::new(40);
    let at = row_point(&mut phone, "recommended-row");
    let before = phone.frame();
    phone.swipe_and_hold(at + Vec2::new(150.0, 0.0), Vec2::new(-200.0, 10.0), 40, 10);
    let mut last = phone.frame();
    for _ in 0..30 {
        last = phone.frame();
    }
    let page = last.page - before.page;
    let row = last.row("recommended-row").map_or(0.0, |r| r.1.x);
    eprintln!("row moved {row:.1} for a 200 pt drag; page moved {page:.1}");
    assert!((180.0..=202.0).contains(&row), "row moved {row}");
    assert!(page.abs() < 2.0, "page moved {page}");
}

/// A quick flick up keeps the page going after the finger lifts, slowing
/// down smoothly: no stop, no jump, no step backwards.
#[test]
fn a_flick_glides_on_smoothly() {
    for start in ["recommended-row", "games"] {
        let mut phone = Phone::new(60);
        let at = if start == "games" {
            Pos2::new(SCREEN.x / 2.0, SCREEN.y - 150.0)
        } else {
            row_point(&mut phone, start)
        };
        let before = phone.frame().page;
        // 240 pt in 6 frames: 2400 pt/s, a brisk flick.
        let frames = phone.swipe(at, Vec2::new(0.0, -240.0), 6);
        let lifted = frames.last().unwrap().page;
        let mut steps = Vec::new();
        let mut page = lifted;
        for _ in 0..120 {
            let f = phone.frame();
            let step = f.page - page;
            assert!(step < 0.5 || f.repaint, "{start}: no new frame asked for while gliding");
            steps.push(step);
            page = f.page;
        }
        let glide = page - lifted;
        let first: Vec<String> = steps.iter().take(12).map(|s| format!("{s:.0}")).collect();
        eprintln!(
            "{start}: during drag {:.0}, glide after lift {glide:.0}, first steps {}",
            lifted - before,
            first.join(" ")
        );
        assert!(glide > 300.0, "{start}: glided only {glide}");
        // Each step a little smaller than the last, never a jump.
        let moving: Vec<f32> = steps.iter().copied().take_while(|s| *s > 0.5).collect();
        for w in moving.windows(2) {
            assert!(w[1] <= w[0] * 1.05 + 0.5, "{start}: steps went {} then {}", w[0], w[1]);
        }
    }
}

/// Frame times while flinging up and down a long list. Not a pass or fail.
#[test]
#[ignore]
fn browse_frame_time() {
    let games: usize = std::env::var("BROWSE_GAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(120);
    let mut phone = Phone::new(games);
    let mut frames = Vec::new();
    for round in 0..6 {
        let dir = if round % 2 == 0 { -1.0 } else { 1.0 };
        let from = Pos2::new(SCREEN.x / 2.0, if dir < 0.0 { 700.0 } else { 250.0 });
        frames.extend(phone.swipe(from, Vec2::new(0.0, 300.0 * dir), 8));
        for _ in 0..90 {
            frames.push(phone.frame());
        }
    }
    let mut build: Vec<f64> = frames.iter().map(|f| f.build_ms).collect();
    let mut tess: Vec<f64> = frames.iter().map(|f| f.tessellate_ms).collect();
    let mut total: Vec<f64> = frames.iter().map(|f| f.build_ms + f.tessellate_ms).collect();
    let verts = frames.iter().map(|f| f.vertices).sum::<usize>() / frames.len();
    let stat = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        (mean, v[v.len() / 2], v[v.len() * 95 / 100], v[v.len() - 1])
    };
    let (b, t, a) = (stat(&mut build), stat(&mut tess), stat(&mut total));
    let furthest = frames.iter().map(|f| f.page).fold(0.0, f32::max);
    println!("{games} games, {} frames, scrolled as far as {furthest:.0}", frames.len());
    println!("build      mean {:.2} median {:.2} p95 {:.2} worst {:.2} ms", b.0, b.1, b.2, b.3);
    println!("tessellate mean {:.2} median {:.2} p95 {:.2} worst {:.2} ms", t.0, t.1, t.2, t.3);
    println!("total      mean {:.2} median {:.2} p95 {:.2} worst {:.2} ms", a.0, a.1, a.2, a.3);
    println!("vertices per frame {verts}");
}

fn open_game(phone: &Phone) -> Option<String> {
    match &phone.menu.home.view {
        crate::hub_home::View::Game(key) => Some(key.clone()),
        crate::hub_home::View::Home => None,
    }
}

#[test]
fn a_tap_opens_a_game_but_a_tap_that_stops_a_glide_does_not() {
    let mut phone = Phone::new(40);
    let at = row_point(&mut phone, "recommended-row");
    // A plain tap, with a little wobble, opens the game under it.
    phone.down(at);
    phone.frame();
    phone.move_to(at + Vec2::new(3.0, -4.0));
    phone.frame();
    phone.up();
    phone.frame();
    phone.frame();
    assert!(open_game(&phone).is_some(), "the tap opened nothing");
    let mut phone = Phone::new(40);
    let at = row_point(&mut phone, "recommended-row");
    phone.swipe(at, Vec2::new(0.0, -240.0), 6);
    for _ in 0..5 {
        phone.frame();
    }
    let gliding = phone.frame().page;
    phone.down(at);
    let stopped = phone.frame().page;
    phone.up();
    phone.frame();
    let mut last = phone.frame();
    for _ in 0..30 {
        last = phone.frame();
    }
    eprintln!("glide at {gliding:.0}, stopped at {stopped:.0}, after {:.0}", last.page);
    assert!(stopped - gliding < 40.0 && (last.page - stopped).abs() < 1.0, "the tap didn't stop the glide");
    assert_eq!(open_game(&phone), None, "the tap that stopped the glide opened a game");
}

#[test]
fn a_drag_does_not_open_the_game_it_started_on() {
    let mut phone = Phone::new(40);
    let at = row_point(&mut phone, "recommended-row");
    phone.swipe_and_hold(at, Vec2::new(0.0, -60.0), 10, 5);
    for _ in 0..5 {
        phone.frame();
    }
    assert_eq!(open_game(&phone), None);
}

/// Writes the Home page, scrolled down a little, as raw RGBA to the file
/// named by BROWSE_SHOT (with its size in the name's place of `WxH`).
#[test]
#[ignore]
fn browse_picture() {
    let Ok(file) = std::env::var("BROWSE_SHOT") else { return };
    let mut phone = Phone::new(40);
    phone.queued.push(Event::PointerMoved(Pos2::new(200.0, 300.0)));
    phone.queued.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: Vec2::new(0.0, -300.0),
        phase: TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
    });
    for _ in 0..90 {
        phone.frame();
    }
    phone.queued.push(Event::PointerGone);
    phone.frame();
    let f = phone.frame();
    let (w, h, px) = phone.picture();
    eprintln!("page at {:.0}, {w}x{h}", f.page);
    std::fs::write(file.replace("WxH", &format!("{w}x{h}")), px).unwrap();
}

/// Prints where the page is on each frame of a flick that starts on a row
/// of games and one that starts below the rows, as `frame,row,below`.
#[test]
#[ignore]
fn browse_trace() {
    let mut traces = Vec::new();
    for start in ["row", "below"] {
        let mut phone = Phone::new(60);
        let at = if start == "row" {
            row_point(&mut phone, "recommended-row")
        } else {
            Pos2::new(SCREEN.x / 2.0, SCREEN.y - 150.0)
        };
        let base = phone.frame().page;
        let mut trace: Vec<f32> =
            phone.swipe(at, Vec2::new(0.0, -240.0), 6).iter().map(|f| f.page - base).collect();
        for _ in 0..140 {
            trace.push(phone.frame().page - base);
        }
        traces.push(trace);
    }
    for (i, (a, b)) in traces[0].iter().zip(&traces[1]).enumerate() {
        println!("TRACE {i},{a:.1},{b:.1}");
    }
}
