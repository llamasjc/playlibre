use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use wasm_bindgen::JsCast;
use web_sys::{HtmlCanvasElement, WebGl2RenderingContext as Gl, WebGlQuery};

const TIME_ELAPSED: u32 = 0x88BF;
const DISJOINT: u32 = 0x8FBB;
const MOST_WAITING: usize = 6;
const AVERAGE: f64 = 0.15;

struct Timer {
    gl: Gl,
    running: Option<WebGlQuery>,
    waiting: VecDeque<WebGlQuery>,
    spare: Vec<WebGlQuery>,
}

thread_local! {
    static TIMER: RefCell<Option<Option<Timer>>> = const { RefCell::new(None) };
    static TOOK: Cell<Option<f64>> = const { Cell::new(None) };
}

fn open() -> Option<Timer> {
    let canvas = web_sys::window()?.document()?.get_element_by_id("game")?;
    let gl =
        canvas.dyn_into::<HtmlCanvasElement>().ok()?.get_context("webgl2").ok()??.dyn_into::<Gl>().ok()?;
    gl.get_extension("EXT_disjoint_timer_query_webgl2").ok()??;
    Some(Timer { gl, running: None, waiting: VecDeque::new(), spare: Vec::new() })
}

fn with(f: impl FnOnce(&mut Timer)) {
    TIMER.with_borrow_mut(|t| {
        if let Some(timer) = t.get_or_insert_with(open) {
            f(timer);
        }
    });
}

pub fn begin() {
    TIMER.with_borrow_mut(|t| {
        if let Some(Some(timer)) = t
            && timer.running.is_none()
            && let Some(query) = timer.spare.pop().or_else(|| timer.gl.create_query())
        {
            timer.gl.begin_query(TIME_ELAPSED, &query);
            timer.running = Some(query);
        }
    });
}

pub fn end() {
    with(|timer| {
        let gl = &timer.gl;
        if let Some(query) = timer.running.take() {
            gl.end_query(TIME_ELAPSED);
            timer.waiting.push_back(query);
        }
        while timer.waiting.len() > MOST_WAITING {
            if let Some(query) = timer.waiting.pop_front() {
                timer.spare.push(query);
            }
        }
        let mut disjoint = None;
        while let Some(query) = timer.waiting.front() {
            if !gl.get_query_parameter(query, Gl::QUERY_RESULT_AVAILABLE).as_bool().unwrap_or(false) {
                break;
            }
            let ns = gl.get_query_parameter(query, Gl::QUERY_RESULT).as_f64();
            let disjoint =
                *disjoint.get_or_insert_with(|| gl.get_parameter(DISJOINT).ok().and_then(|v| v.as_bool()));
            if let (Some(ns), Some(false)) = (ns, disjoint) {
                let ms = ns / 1e6;
                TOOK.set(Some(TOOK.get().map_or(ms, |took| took + (ms - took) * AVERAGE)));
            }
            if let Some(query) = timer.waiting.pop_front() {
                timer.spare.push(query);
            }
        }
    });
}

pub fn took() -> Option<f64> {
    TOOK.get()
}
