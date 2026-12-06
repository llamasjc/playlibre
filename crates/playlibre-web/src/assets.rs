//! Pictures, meshes and sounds from the Hub, fetched by the browser and
//! kept in memory for this visit.

use std::cell::{Cell, RefCell};

use sha2::{Digest, Sha256};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

thread_local! {
    static HUB: RefCell<String> = const { RefCell::new(String::new()) };
    static FETCHING: Cell<usize> = const { Cell::new(0) };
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
