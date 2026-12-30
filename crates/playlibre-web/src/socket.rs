//! The connection to the game: a WebSocket to the Hub, which passes it on
//! to the game server (see `playlibre_hub`'s `web_play`).

use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};

const MOST_BUFFERED: usize = 16 * 1024;
const KEEP: usize = 256 * 1024;

#[derive(Default)]
struct State {
    open: bool,
    closed: bool,
    /// The session let go of it.
    dropped: bool,
    /// Bytes that have come in, read up to `read`.
    incoming: Vec<u8>,
    read: usize,
    /// Bytes written and not given to the browser yet.
    waiting: Vec<u8>,
    /// How many the browser hadn't sent yet when it was last asked.
    buffered: usize,
    ever_open: bool,
    reason: String,
}

type Shared = Arc<Mutex<State>>;

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The browser's side of a [`Socket`], which only the page's main thread may touch.
struct Line {
    socket: WebSocket,
    state: Shared,
    out: RefCell<js_sys::Uint8Array>,
    // Kept alive for as long as the socket is.
    _handlers: [Closure<dyn FnMut(JsValue)>; 3],
}

thread_local! {
    static LINES: RefCell<Vec<Line>> = const { RefCell::new(Vec::new()) };
}

impl Line {
    /// Sends what was written. False once it is no longer needed.
    fn pump(&self) -> bool {
        let mut state = lock(&self.state);
        if state.open && !state.closed && !state.waiting.is_empty() {
            // A copy: a socket takes no bytes from memory that threads share.
            let n = state.waiting.len() as u32;
            let mut out = self.out.borrow_mut();
            if out.length() < n {
                *out = js_sys::Uint8Array::new_with_length(n.next_power_of_two().max(4096));
            }
            let bytes = out.subarray(0, n);
            bytes.copy_from(&state.waiting);
            if self.socket.send_with_array_buffer_view(&bytes).is_err() {
                state.closed = true;
            }
            state.waiting.clear();
            if state.waiting.capacity() > KEEP {
                state.waiting.shrink_to(KEEP);
            }
        }
        state.buffered = self.socket.buffered_amount() as usize;
        !state.dropped
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        let _ = self.socket.close();
    }
}

/// Sends what was written since the last time.
pub fn pump() {
    LINES.with_borrow_mut(|lines| lines.retain(Line::pump));
}

/// What became of a [`Socket`], once the session owns it.
#[derive(Clone)]
pub struct Watch(Shared);

impl Watch {
    /// Why it closed, if it said, and whether it ever opened.
    pub fn why(&self) -> (bool, String) {
        let state = lock(&self.0);
        (state.ever_open, state.reason.clone())
    }
}

/// A WebSocket as a byte stream that never blocks, for
/// `PlaySession::join_over`: reads give what has arrived so far or
/// `WouldBlock`, and writes go out with the next [`pump`] unless more than
/// [`MOST_BUFFERED`] are not yet sent.
pub struct Socket {
    state: Shared,
}

impl Socket {
    pub fn connect(url: &str) -> Result<Self, String> {
        let socket = WebSocket::new(url).map_err(|e| format!("could not connect: {e:?}"))?;
        socket.set_binary_type(BinaryType::Arraybuffer);
        let state = Shared::default();
        let on_open = {
            let state = state.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |_| {
                {
                    let mut state = lock(&state);
                    state.open = true;
                    state.ever_open = true;
                }
                pump();
            })
        };
        let on_message = {
            let state = state.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                let Ok(event) = event.dyn_into::<MessageEvent>() else { return };
                if let Ok(buffer) = event.data().dyn_into::<js_sys::ArrayBuffer>() {
                    let bytes = js_sys::Uint8Array::new(&buffer);
                    let n = bytes.length() as usize;
                    let mut state = lock(&state);
                    let incoming = &mut state.incoming;
                    let len = incoming.len();
                    incoming.resize(len + n, 0);
                    bytes.copy_to(&mut incoming[len..]);
                    drop(state);
                    crate::wake::nudge();
                }
            })
        };
        let on_close = {
            let state = state.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                let mut state = lock(&state);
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
        let line = Line {
            socket,
            state: state.clone(),
            out: RefCell::new(js_sys::Uint8Array::new_with_length(0)),
            _handlers: [on_open, on_message, on_close],
        };
        LINES.with_borrow_mut(|lines| lines.push(line));
        Ok(Self { state })
    }

    pub fn watch(&self) -> Watch {
        Watch(self.state.clone())
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut state = lock(&self.state);
        let State { incoming, read, closed, .. } = &mut *state;
        let left = &incoming[*read..];
        if left.is_empty() {
            return if *closed { Ok(0) } else { Err(ErrorKind::WouldBlock.into()) };
        }
        let n = buf.len().min(left.len());
        buf[..n].copy_from_slice(&left[..n]);
        *read += n;
        if *read == incoming.len() {
            incoming.clear();
            *read = 0;
            if incoming.capacity() > KEEP {
                incoming.shrink_to(KEEP);
            }
        } else if *read >= KEEP && *read * 2 >= incoming.len() {
            incoming.drain(..*read);
            *read = 0;
        }
        Ok(n)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(ErrorKind::BrokenPipe.into());
        }
        if state.open && state.buffered + state.waiting.len() > MOST_BUFFERED {
            return Err(ErrorKind::WouldBlock.into());
        }
        state.waiting.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        lock(&self.state).dropped = true;
    }
}
