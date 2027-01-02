//! Pictures, meshes and sounds from the Hub, fetched by the browser and
//! kept in memory for this visit.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

thread_local! {
    static HUB: RefCell<String> = const { RefCell::new(String::new()) };
    static FETCHING: Cell<usize> = const { Cell::new(0) };
    static FONTS: Cell<bool> = const { Cell::new(false) };
    static FONT_ARRIVED: Cell<bool> = const { Cell::new(false) };
    static EMOJI: Cell<bool> = const { Cell::new(false) };
    static TOLD: Cell<bool> = const { Cell::new(false) };
    static AHEAD: RefCell<VecDeque<String>> = const { RefCell::new(VecDeque::new()) };
    static WARMING: Cell<usize> = const { Cell::new(0) };
}

const WARM_AT_ONCE: usize = 4;

const ARRIVAL_MS: i32 = 250;

fn version() -> String {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector("meta[name=\"playlibre-player\"]").ok().flatten())
        .and_then(|m| m.get_attribute("content"))
        .unwrap_or_default()
}

pub fn emoji() {
    if EMOJI.replace(true) {
        return;
    }
    wasm_bindgen_futures::spawn_local(async {
        if let Some(bytes) = get(&format!("/player/emoji.bin?v={}", version())).await {
            crate::emoji::add(bytes);
        }
    });
}

pub fn cjk_fonts() -> bool {
    if !FONTS.replace(true) {
        for (name, file) in [("noto-sc", "NotoSansSC"), ("noto-jp", "NotoSansJP"), ("noto-kr", "NotoSansKR")]
        {
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(bytes) = get(&format!("/player/{file}-Regular.otf?v={}", version())).await {
                    crate::theme::add_cjk(name, bytes);
                    FONT_ARRIVED.set(true);
                }
            });
        }
    }
    FONT_ARRIVED.replace(false)
}

/// Fetches the Hub's files from `hub` from now on.
pub fn start(hub: &str) {
    HUB.with_borrow_mut(|h| *h = hub.trim_end_matches('/').to_owned());
    // The folder is never used: a web page keeps them in memory.
    playlibre_engine::pictures::set_hub_assets(std::path::PathBuf::new(), fetch);
    playlibre_engine::pictures::set_hub_ahead(fetch_ahead);
    playlibre_engine::pictures::set_library(look_up);
    playlibre_engine::pictures::set_picture_fetch(fetch_picture);
}

fn fetch_picture(file: String) {
    ask(Ask::Picture(file));
}

fn look_up(number: String) {
    ask(Ask::Library(number));
}

fn fetch(hash: String) {
    ask(Ask::Asset(hash));
}

fn fetch_ahead(hash: String) {
    ask(Ask::Ahead(hash));
}

enum Ask {
    Library(String),
    Asset(String),
    Ahead(String),
    Picture(String),
}

static ASKED: Mutex<Vec<Ask>> = Mutex::new(Vec::new());

/// Only the page's main thread can fetch: [`pump`] does it there.
fn ask(ask: Ask) {
    ASKED.lock().unwrap_or_else(PoisonError::into_inner).push(ask);
}

pub fn pump() {
    let asked = std::mem::take(&mut *ASKED.lock().unwrap_or_else(PoisonError::into_inner));
    for ask in asked {
        match ask {
            Ask::Library(number) => look_up_now(number),
            Ask::Asset(hash) => fetch_now(hash),
            Ask::Ahead(hash) => AHEAD.with_borrow_mut(|a| a.push_back(hash)),
            Ask::Picture(file) => picture_now(file),
        }
    }
    while FETCHING.get() == 0 && WARMING.get() < WARM_AT_ONCE {
        let Some(hash) = AHEAD.with_borrow_mut(VecDeque::pop_front) else { break };
        warm(hash);
    }
}

fn warm(hash: String) {
    let url = HUB.with_borrow(|hub| format!("{hub}/assets/{hash}"));
    WARMING.set(WARMING.get() + 1);
    wasm_bindgen_futures::spawn_local(async move {
        let _ = get_buffer(&url).await;
        WARMING.set(WARMING.get() - 1);
    });
}

/// Asks the Hub which of its files a creators' library number is.
fn look_up_now(number: String) {
    let url = HUB.with_borrow(|hub| format!("{hub}/library/{number}"));
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else { return };
        let response = match JsFuture::from(window.fetch_with_str(&url)).await {
            Ok(r) => r.dyn_into::<web_sys::Response>().ok(),
            Err(_) => None,
        };
        // A page has no quiet way to wait and ask again: a failed lookup
        // counts as missing for this visit.
        let Some(response) = response.filter(|r| r.ok()) else {
            playlibre_engine::pictures::library_found(&number, None);
            return;
        };
        let text = match response.text() {
            Ok(p) => JsFuture::from(p).await.ok().and_then(|t| t.as_string()),
            Err(_) => None,
        };
        let item: Option<playlibre_instance::serde_json::Value> =
            text.and_then(|t| playlibre_instance::serde_json::from_str(&t).ok());
        let address = item.and_then(|item| {
            let hash = item.get("hash")?.as_str()?;
            let ending = item.get("ending")?.as_str()?;
            Some(format!("{}{hash}.{ending}", playlibre_engine::pictures::HUB_ASSET))
        });
        playlibre_engine::pictures::library_found(&number, address);
    });
}

fn picture_now(file: String) {
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(bytes) = get(&format!("/player/pictures/{file}?v={}", version())).await {
            playlibre_engine::pictures::picture_arrived(file, bytes);
        }
    });
}

fn fetch_now(hash: String) {
    let url = HUB.with_borrow(|hub| format!("{hub}/assets/{hash}"));
    FETCHING.set(FETCHING.get() + 1);
    wasm_bindgen_futures::spawn_local(async move {
        if let Some(buffer) = get_buffer(&url).await
            && sha256(&buffer).await == hash
        {
            playlibre_engine::pictures::keep_hub_asset_owned(
                &hash,
                js_sys::Uint8Array::new(&buffer).to_vec(),
            );
        }
        FETCHING.set(FETCHING.get() - 1);
        arrived();
    });
}

fn arrived() {
    if FETCHING.get() == 0 {
        playlibre_engine::pictures::hub_asset_arrived();
        return;
    }
    if TOLD.replace(true) {
        return;
    }
    let Some(window) = web_sys::window() else { return };
    let tell = wasm_bindgen::closure::Closure::once_into_js(|| {
        TOLD.set(false);
        playlibre_engine::pictures::hub_asset_arrived();
    });
    if window.set_timeout_with_callback_and_timeout_and_arguments_0(tell.unchecked_ref(), ARRIVAL_MS).is_err()
    {
        TOLD.set(false);
    }
}

async fn sha256(buffer: &js_sys::ArrayBuffer) -> String {
    let subtle =
        web_sys::window().filter(|w| w.is_secure_context()).and_then(|w| w.crypto().ok()).map(|c| c.subtle());
    if let Some(subtle) = subtle
        && let Ok(promise) = subtle.digest_with_str_and_buffer_source("SHA-256", buffer)
        && let Ok(digest) = JsFuture::from(promise).await
        && let Ok(digest) = digest.dyn_into::<js_sys::ArrayBuffer>()
    {
        return data_encoding::HEXLOWER.encode(&js_sys::Uint8Array::new(&digest).to_vec());
    }
    let bytes = js_sys::Uint8Array::new(buffer).to_vec();
    data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes))
}

async fn get_buffer(url: &str) -> Option<js_sys::ArrayBuffer> {
    let window = web_sys::window()?;
    let response = JsFuture::from(window.fetch_with_str(url)).await.ok()?;
    let response: web_sys::Response = response.dyn_into().ok()?;
    if !response.ok() {
        return None;
    }
    JsFuture::from(response.array_buffer().ok()?).await.ok()?.dyn_into().ok()
}

async fn get(url: &str) -> Option<Vec<u8>> {
    let buffer = get_buffer(url).await?;
    Some(js_sys::Uint8Array::new(&buffer).to_vec())
}
