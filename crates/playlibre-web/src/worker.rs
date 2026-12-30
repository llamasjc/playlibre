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

struct Page {
    worker: web_sys::Worker,
    busy: Cell<u32>,
    queued: Cell<u32>,
    dead: Cell<bool>,
    calls: RefCell<HashMap<u32, Rc<Slot>>>,
}

#[derive(Default)]
struct Pool {
    pages: Vec<Rc<Page>>,
    done: Done,
    lost: Rc<Cell<bool>>,
    next: Cell<u32>,
}

impl Pool {
    fn page(&self) -> Option<&Rc<Page>> {
        self.pages.iter().filter(|p| !p.dead.get()).min_by_key(|p| p.busy.get())
    }
}

fn post(page: &Page, message: &js_sys::Array, bytes: &js_sys::Uint8Array) -> bool {
    page.worker.post_message_with_transfer(message, &js_sys::Array::of1(&bytes.buffer())).is_ok()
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
    page.worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let on_error = Closure::<dyn FnMut()>::new(die);
    page.worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();
}

pub fn setup() {
    let Some(window) = web_sys::window() else { return };
    let Ok(workers) = js_sys::Reflect::get(&window, &"playlibreWorkers".into()) else { return };
    let Ok(workers) = workers.dyn_into::<js_sys::Array>() else { return };
    let mut pool = Pool::default();
    for worker in workers.iter() {
        let Ok(worker) = worker.dyn_into::<web_sys::Worker>() else { continue };
        let page = Rc::new(Page {
            worker,
            busy: Cell::new(0),
            queued: Cell::new(0),
            dead: Cell::new(false),
            calls: RefCell::default(),
        });
        listen(&page, &pool.done, &pool.lost);
        pool.pages.push(page);
    }
    if !pool.pages.is_empty() {
        offload::set_worker(Rc::new(pool));
    }
}

#[wasm_bindgen]
pub fn work(kind: u8, job: &[u8]) -> Vec<u8> {
    crate::wasi::setup();
    offload::work(kind, job)
}
