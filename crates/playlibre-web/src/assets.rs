//! Pictures, meshes and sounds from the Hub, fetched by the browser and
//! kept in memory for this visit.

use std::cell::{Cell, RefCell};

use sha2::{Digest, Sha256};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

thread_local! {
    static HUB: RefCell<String> = const { RefCell::new(String::new()) };
    static FETCHING: Cell<usize> = const { Cell::new(0) };
    static FONT: Cell<u8> = const { Cell::new(0) };
}

pub fn chinese_font() -> bool {
    match FONT.get() {
        0 => {
            FONT.set(1);
            wasm_bindgen_futures::spawn_local(async {
                let version = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.query_selector("meta[name=\"playlibre-player\"]").ok().flatten())
                    .and_then(|m| m.get_attribute("content"))
                    .unwrap_or_default();
                if let Some(bytes) = get(&format!("/player/NotoSansSC-Regular.otf?v={version}")).await {
                    crate::theme::add_chinese(bytes);
                    FONT.set(2);
                }
            });
            false
        }
        2 => {
            FONT.set(3);
            true
        }
        _ => false,
    }
}

/// Fetches the Hub's files from `hub` from now on.
pub fn start(hub: &str) {
    HUB.with_borrow_mut(|h| *h = hub.trim_end_matches('/').to_owned());
    // The folder is never used: a web page keeps them in memory.
    playlibre_engine::pictures::set_hub_assets(std::path::PathBuf::new(), fetch);
}

fn fetch(hash: String) {
    let url = HUB.with_borrow(|hub| format!("{hub}/assets/{hash}"));
    FETCHING.set(FETCHING.get() + 1);
    wasm_bindgen_futures::spawn_local(async move {
        let bytes = get(&url).await;
        // Only what the hash says: nobody on the way can swap in another file.
        if let Some(bytes) = bytes
            && data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes)) == hash
        {
            playlibre_engine::pictures::keep_hub_asset(&hash, &bytes);
        }
        FETCHING.set(FETCHING.get() - 1);
        if FETCHING.get() == 0 {
            playlibre_engine::pictures::hub_asset_arrived();
        }
    });
}

async fn get(url: &str) -> Option<Vec<u8>> {
    let window = web_sys::window()?;
    let response = JsFuture::from(window.fetch_with_str(url)).await.ok()?;
    let response: web_sys::Response = response.dyn_into().ok()?;
    if !response.ok() {
        return None;
    }
    let buffer = JsFuture::from(response.array_buffer().ok()?).await.ok()?;
    Some(js_sys::Uint8Array::new(&buffer).to_vec())
}
