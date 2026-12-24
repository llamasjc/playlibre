//! Pictures scripts draw pixel by pixel (EditableImage), shared with the
//! renderer by name ("editable://<key>", the value of the object's Image).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// One drawn picture as it was last flushed.
pub struct Drawn {
    /// Changes each time the pixels do, so the renderer knows to upload them.
    pub version: u64,
    /// Width and height in pixels.
    pub size: [usize; 2],
    /// Four bytes a pixel (red, green, blue, alpha), row by row.
    pub rgba: Vec<u8>,
}

static IMAGES: Mutex<Option<HashMap<String, Arc<Drawn>>>> = Mutex::new(None);
static VERSION: AtomicU64 = AtomicU64::new(1);
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// The prefix of the Image value that names a drawn picture.
pub const PREFIX: &str = "editable://";

/// The drawn picture named by an Image value, if there is one.
pub fn image(name: &str) -> Option<Arc<Drawn>> {
    let key = name.strip_prefix(PREFIX)?;
    IMAGES.lock().ok()?.as_ref()?.get(key).cloned()
}

/// Goes up each time a picture is drawn or forgotten, so nobody has to look
/// through them all to see that nothing changed.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// A name no other drawn picture has.
pub(crate) fn new_key() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("e{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn store(key: &str, size: [usize; 2], rgba: Vec<u8>) {
    let version = VERSION.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut images) = IMAGES.lock() {
        images
            .get_or_insert_with(HashMap::new)
            .insert(key.to_owned(), Arc::new(Drawn { version, size, rgba }));
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

pub(crate) fn forget(key: &str) {
    if let Ok(mut images) = IMAGES.lock()
        && let Some(images) = images.as_mut()
    {
        images.remove(key);
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

/// The pictures one VM's scripts drew, gone when the VM is.
#[derive(Default)]
pub(crate) struct Keys(std::cell::RefCell<std::collections::HashSet<String>>);

impl Keys {
    pub(crate) fn store(&self, key: String, size: [usize; 2], rgba: Vec<u8>) {
        store(&key, size, rgba);
        self.0.borrow_mut().insert(key);
    }

    pub(crate) fn forget(&self, key: &str) {
        forget(key);
        self.0.borrow_mut().remove(key);
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        for key in self.0.get_mut().iter() {
            forget(key);
        }
    }
}

pub type PictureLoader = fn(&str) -> Option<([usize; 2], Vec<u8>)>;
pub type MeshLoader = fn(&str) -> Option<Vec<f32>>;

static LOADERS: std::sync::OnceLock<(PictureLoader, MeshLoader)> = std::sync::OnceLock::new();

pub fn set_loaders(picture: PictureLoader, mesh: MeshLoader) {
    let _ = LOADERS.set((picture, mesh));
}

pub(crate) fn load_picture(name: &str) -> Option<([usize; 2], Vec<u8>)> {
    if let Some(drawn) = image(name) {
        return Some((drawn.size, drawn.rgba.clone()));
    }
    (LOADERS.get()?.0)(name)
}

pub(crate) fn load_mesh(name: &str) -> Option<Vec<f32>> {
    use playlibre_instance::solid;
    if let Some(corners) = solid::shaded(name) {
        return Some(corners);
    }
    if let Some(corners) = solid::triangles(name) {
        return Some(
            corners
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|c| [c[0], c[1], c[2], 0.0, 0.0, 0.0, 0.0, 0.0])
                .collect(),
        );
    }
    (LOADERS.get()?.1)(name)
}
