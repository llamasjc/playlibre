use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use playlibre_engine::offload;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

struct PageWorker {
    worker: web_sys::Worker,
    done: Rc<RefCell<[VecDeque<Vec<u8>>; 1]>>,
    dead: Rc<Cell<bool>>,
}

impl offload::Worker for PageWorker {
    fn send(&self, kind: u8, job: Vec<u8>) -> bool {
        if self.dead.get() {
            return false;
        }
        let bytes = js_sys::Uint8Array::from(&job[..]);
        let message = js_sys::Array::of2(&kind.into(), &bytes);
        self.worker.post_message_with_transfer(&message, &js_sys::Array::of1(&bytes.buffer())).is_ok()
    }

    fn take(&self, kind: u8) -> Option<Vec<u8>> {
        self.done.borrow_mut().get_mut(usize::from(kind))?.pop_front()
    }

    fn alive(&self) -> bool {
        !self.dead.get()
    }
}

pub fn setup() {
    let Some(window) = web_sys::window() else { return };
    let Ok(worker) = js_sys::Reflect::get(&window, &"playlibreWorker".into()) else { return };
    let Ok(worker) = worker.dyn_into::<web_sys::Worker>() else { return };
    let done: Rc<RefCell<[VecDeque<Vec<u8>>; 1]>> = Rc::default();
    let dead = Rc::new(Cell::new(false));
    let (into, gone) = (done.clone(), dead.clone());
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
        let data = event.data();
        let kind = js_sys::Reflect::get(&data, &0.into()).ok().and_then(|k| k.as_f64());
        let bytes =
            js_sys::Reflect::get(&data, &1.into()).ok().and_then(|b| b.dyn_into::<js_sys::Uint8Array>().ok());
        match (kind, bytes) {
            (Some(kind), Some(bytes)) => {
                if let Some(queue) = into.borrow_mut().get_mut(kind as usize) {
                    queue.push_back(bytes.to_vec());
                }
            }
            _ => gone.set(true),
        }
    });
    worker.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    on_message.forget();
    let gone = dead.clone();
    let on_error = Closure::<dyn FnMut()>::new(move || gone.set(true));
    worker.set_onerror(Some(on_error.as_ref().unchecked_ref()));
    on_error.forget();
    offload::set_worker(Rc::new(PageWorker { worker, done, dead }));
}

#[wasm_bindgen]
pub fn work(kind: u8, job: &[u8]) -> Vec<u8> {
    offload::work(kind, job)
}
