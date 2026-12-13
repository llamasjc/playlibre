//! The connection to the game: a WebSocket to the Hub, which passes it on
//! to the game server (see `playlibre_hub`'s `web_play`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::rc::Rc;

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

const MOST_BUFFERED: u32 = 16 * 1024;

#[derive(Default)]
struct State {
    open: bool,
    closed: bool,
    /// Bytes that have come in and not been read yet.
    incoming: VecDeque<u8>,
    /// Bytes written before the socket opened.
    waiting: Vec<u8>,
    ever_open: bool,
    reason: String,
}

/// What became of a [`Socket`], once the session owns it.
#[derive(Clone)]
pub struct Watch(Rc<RefCell<State>>);

impl Watch {
    /// Why it closed, if it said, and whether it ever opened.
    pub fn why(&self) -> (bool, String) {
        let state = self.0.borrow();
        (state.ever_open, state.reason.clone())
    }
}

/// A WebSocket as a byte stream that never blocks, for
/// `PlaySession::join_over`: reads give what has arrived so far or
/// `WouldBlock`, and writes go out unless the browser holds more than
/// [`MOST_BUFFERED`] not yet sent.
pub struct Socket {
    socket: WebSocket,
    state: Rc<RefCell<State>>,
    // Kept alive for as long as the socket is.
    _handlers: [Closure<dyn FnMut(JsValue)>; 3],
}

impl Socket {
    pub fn connect(url: &str) -> Result<Self, String> {
        let socket = WebSocket::new(url).map_err(|e| format!("could not connect: {e:?}"))?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let state = Rc::new(RefCell::new(State::default()));
        let on_open = {
            let (state, socket) = (state.clone(), socket.clone());
            Closure::<dyn FnMut(JsValue)>::new(move |_| {
                let mut state = state.borrow_mut();
                state.open = true;
                state.ever_open = true;
                let waiting = std::mem::take(&mut state.waiting);
                if !waiting.is_empty() && socket.send_with_u8_array(&waiting).is_err() {
                    state.closed = true;
                }
            })
        };
        let on_message = {
            let state = state.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                let Ok(event) = event.dyn_into::<MessageEvent>() else { return };
                if let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() {
                    let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
                    state.borrow_mut().incoming.extend(bytes);
                    crate::wake::nudge();
                }
            })
        };
        let on_close = {
            let state = state.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                let mut state = state.borrow_mut();
                state.closed = true;
                if let Ok(event) = event.dyn_into::<CloseEvent>() {
                    state.reason = event.reason();
                }
            })
        };
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        // An error is always followed by a close.
        Ok(Self { socket, state, _handlers: [on_open, on_message, on_close] })
    }

    pub fn watch(&self) -> Watch {
        Watch(self.state.clone())
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut state = self.state.borrow_mut();
        if state.incoming.is_empty() {
            return if state.closed { Ok(0) } else { Err(ErrorKind::WouldBlock.into()) };
        }
        let n = buf.len().min(state.incoming.len());
        for (to, from) in buf.iter_mut().zip(state.incoming.drain(..n)) {
            *to = from;
        }
        Ok(n)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut state = self.state.borrow_mut();
        if state.closed {
            return Err(ErrorKind::BrokenPipe.into());
        }
        if !state.open {
            state.waiting.extend_from_slice(buf);
            return Ok(buf.len());
        }
        if self.socket.buffered_amount() > MOST_BUFFERED {
            return Err(ErrorKind::WouldBlock.into());
        }
        self.socket.send_with_u8_array(buf).map_err(|_| std::io::Error::from(ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
    }
}
