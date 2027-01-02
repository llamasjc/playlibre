use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use playlibre_engine::offload;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

type Done = Rc<RefCell<[VecDeque<Vec<u8>>; 1]>>;

const IDLE: f64 = 20_000.0;
const TIDY: f64 = 1000.0;

#[derive(Default)]
pub struct Slot {
    out: RefCell<Option<Option<Vec<u8>>>>,
    waker: RefCell<Option<Waker>>,
}

impl Slot {
    pub fn fill(&self, out: Option<Vec<u8>>) {
        *self.out.borrow_mut() = Some(out);
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

pub struct Wait(pub Rc<Slot>);

impl Future for Wait {
    type Output = Option<Vec<u8>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(out) = self.0.out.borrow_mut().take() {
            return Poll::Ready(out);
        }
        *self.0.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }
}

type Handlers = (Closure<dyn FnMut(web_sys::MessageEvent)>, Closure<dyn FnMut()>);

struct Page {
    worker: RefCell<web_sys::Worker>,
    busy: Cell<u32>,
    queued: Cell<u32>,
    dead: Cell<bool>,
    resting: Cell<bool>,
    idle_since: Cell<f64>,
    calls: RefCell<HashMap<u32, Rc<Slot>>>,
    handlers: RefCell<Option<Handlers>>,
}

impl Page {
    fn up(&self) -> bool {
        !self.dead.get() && !self.resting.get()
    }
}

#[derive(Default)]
struct Pool {
    pages: Vec<Rc<Page>>,
    done: Done,
    lost: Rc<Cell<bool>>,
    next: Cell<u32>,
    tidied: Cell<f64>,
}

impl Pool {
    fn page(&self) -> Option<&Rc<Page>> {
        let page = self.pages.iter().filter(|p| p.up()).min_by_key(|p| p.busy.get());
        if page.is_none_or(|p| p.busy.get() > 0)
            && let Some(resting) = self.pages.iter().find(|p| p.resting.get() && !p.dead.get())
            && self.wake(resting)
        {
            return Some(resting);
        }
        page
    }

    fn wake(&self, page: &Rc<Page>) -> bool {
        let Some(worker) = spawn() else { return false };
        *page.worker.borrow_mut() = worker;
        page.resting.set(false);
        page.idle_since.set(crate::wake::now());
        listen(page, &self.done, &self.lost);
        true
    }

    fn tidy(&self) {
        let now = crate::wake::now();
        if now - self.tidied.get() < TIDY {
            return;
        }
        self.tidied.set(now);
        let mut up = self.pages.iter().filter(|p| p.up()).count();
        for page in &self.pages {
            if up > 1 && page.up() && page.busy.get() == 0 && now - page.idle_since.get() > IDLE {
                page.worker.borrow().terminate();
                page.handlers.borrow_mut().take();
                page.resting.set(true);
                up -= 1;
            }
        }
    }
}

thread_local! {
    static POOL: RefCell<Option<Rc<Pool>>> = const { RefCell::new(None) };
}

pub fn tidy() {
    POOL.with_borrow(|pool| pool.as_ref().map(|pool| pool.tidy()));
}

fn spawn() -> Option<web_sys::Worker> {
    let window = web_sys::window()?;
    let spawn = js_sys::Reflect::get(&window, &"playlibreWorker".into()).ok()?;
    spawn.dyn_ref::<js_sys::Function>()?.call0(&window).ok()?.dyn_into().ok()
}

fn post(page: &Page, message: &js_sys::Array, bytes: &js_sys::Uint8Array) -> bool {
    page.worker.borrow().post_message_with_transfer(message, &js_sys::Array::of1(&bytes.buffer())).is_ok()
}

impl offload::Worker for Pool {
    fn send(&self, kind: u8, job: Vec<u8>) -> bool {
        let Some(page) = self.page().filter(|_| !self.lost.get()) else { return false };
        let bytes = js_sys::Uint8Array::from(&job[..]);
        drop(job);
        if !post(page, &js_sys::Array::of2(&kind.into(), &bytes), &bytes) {
            return false;
        }
        page.busy.set(page.busy.get() + 1);
        page.queued.set(page.queued.get() + 1);
        true
    }

    fn take(&self, kind: u8) -> Option<Vec<u8>> {
        self.done.borrow_mut().get_mut(usize::from(kind))?.pop_front()
    }

    fn alive(&self) -> bool {
        !self.lost.get() && self.pages.iter().any(|p| !p.dead.get())
    }

    fn call(&self, kind: u8, job: Vec<u8>) -> Option<offload::Reply> {
        let page = self.page()?;
        let id = self.next.get();
        self.next.set(id.wrapping_add(1));
        let bytes = js_sys::Uint8Array::from(&job[..]);
        drop(job);
        if !post(page, &js_sys::Array::of3(&kind.into(), &bytes, &id.into()), &bytes) {
            return None;
        }
        let slot = Rc::new(Slot::default());
        page.calls.borrow_mut().insert(id, slot.clone());
        page.busy.set(page.busy.get() + 1);
        Some(Box::pin(Wait(slot)))
    }
}

fn listen(page: &Rc<Page>, done: &Done, lost: &Rc<Cell<bool>>) {
    let die = {
        let (page, lost) = (Rc::downgrade(page), lost.clone());
        move || {
            let Some(page) = page.upgrade() else { return };
            page.dead.set(true);
            if page.queued.get() > 0 {
                lost.set(true);
            }
            let calls: Vec<_> = page.calls.borrow_mut().drain().collect();
            for (_, slot) in calls {
                slot.fill(None);
            }
        }
    };
    let on_message = {
        let (page, done, die) = (Rc::downgrade(page), done.clone(), die.clone());
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let Some(page) = page.upgrade() else { return };
            let data = event.data();
            let kind = js_sys::Reflect::get(&data, &0.into()).ok().and_then(|k| k.as_f64());
            let bytes = js_sys::Reflect::get(&data, &1.into())
                .ok()
                .and_then(|b| b.dyn_into::<js_sys::Uint8Array>().ok());
            let id = js_sys::Reflect::get(&data, &2.into()).ok().and_then(|i| i.as_f64());
            let (Some(kind), Some(bytes)) = (kind, bytes) else { return die() };
            page.busy.set(page.busy.get().saturating_sub(1));
            if page.busy.get() == 0 {
                page.idle_since.set(crate::wake::now());
            }
            if let Some(id) = id {
                let slot = page.calls.borrow_mut().remove(&(id as u32));
                if let Some(slot) = slot {
                    slot.fill(Some(bytes.to_vec()));
                }
                return;
            }
            page.queued.set(page.queued.get().saturating_sub(1));
            if let Some(queue) = done.borrow_mut().get_mut(kind as usize) {
                queue.push_back(bytes.to_vec());
            }
        })
    };
    let on_error = Closure::<dyn FnMut()>::new(die);
    let worker = page.worker.borrow();
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    *page.handlers.borrow_mut() = Some((on_message, on_error));
}

pub fn setup() {
    let Some(window) = web_sys::window() else { return };
    let Ok(workers) = js_sys::Reflect::get(&window, &"playlibreWorkers".into()) else { return };
    let Ok(workers) = workers.dyn_into::<js_sys::Array>() else { return };
    let mut pool = Pool::default();
    for worker in workers.iter() {
        let Ok(worker) = worker.dyn_into::<web_sys::Worker>() else { continue };
        let page = Rc::new(Page {
            worker: RefCell::new(worker),
            busy: Cell::new(0),
            queued: Cell::new(0),
            dead: Cell::new(false),
            resting: Cell::new(false),
            idle_since: Cell::new(crate::wake::now()),
            calls: RefCell::default(),
            handlers: RefCell::default(),
        });
        listen(&page, &pool.done, &pool.lost);
        pool.pages.push(page);
    }
    if !pool.pages.is_empty() {
        let pool = Rc::new(pool);
        POOL.set(Some(pool.clone()));
        offload::set_worker(pool);
    }
}

#[wasm_bindgen]
pub fn work(kind: u8, job: &[u8]) -> Vec<u8> {
    crate::wasi::setup();
    offload::work(kind, job)
}
