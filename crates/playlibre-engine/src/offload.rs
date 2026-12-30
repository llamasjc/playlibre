use std::cell::RefCell;
use std::rc::Rc;

pub const TERRAIN: u8 = 0;
pub const PICTURE: u8 = 1;
pub const MODEL: u8 = 2;
pub const SOUND: u8 = 3;
pub const SCRIPT: u8 = 4;

pub type Reply = std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<u8>>>>>;

pub trait Worker {
    fn send(&self, kind: u8, job: Vec<u8>) -> bool;
    fn take(&self, kind: u8) -> Option<Vec<u8>>;
    fn alive(&self) -> bool;
    fn call(&self, kind: u8, job: Vec<u8>) -> Option<Reply>;
}

thread_local! {
    static WORKER: RefCell<Option<Rc<dyn Worker>>> = const { RefCell::new(None) };
}

pub fn set_worker(worker: Rc<dyn Worker>) {
    WORKER.set(Some(worker));
}

pub(crate) fn worker() -> Option<Rc<dyn Worker>> {
    WORKER.with_borrow(|w| w.clone()).filter(|w| w.alive())
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn call(kind: u8, job: Vec<u8>) -> Option<Vec<u8>> {
    let reply = worker()?.call(kind, job)?;
    reply.await
}

/// Has the scripts asked for ahead compiled on the workers.
#[cfg(target_arch = "wasm32")]
pub fn compile_scripts() {
    let asked = playlibre_script::precompile::asked();
    let Some(worker) = worker().filter(|_| !asked.is_empty()) else { return };
    let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    for source in asked {
        let Some(reply) = worker.call(SCRIPT, source.as_bytes().to_vec()) else { return };
        pool.spawn(async move {
            if let Some(code) = reply.await.filter(|c| !c.is_empty()) {
                playlibre_script::precompile::made(&source, code);
            }
        })
        .detach();
    }
}

pub fn work(kind: u8, job: &[u8]) -> Vec<u8> {
    match kind {
        TERRAIN => crate::terrain_view::work(job),
        PICTURE => crate::pictures::picture_work(job),
        MODEL => crate::mesh_files::model_work(job),
        SOUND => crate::mixer::sound_work(job),
        SCRIPT => playlibre_script::precompile::compile(job).unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[derive(Default)]
pub(crate) struct Writer(pub Vec<u8>);

impl Writer {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn at(&mut self, (x, y, z): (i32, i32, i32)) {
        for v in [x, y, z] {
            self.0.extend_from_slice(&v.to_le_bytes());
        }
    }
    pub fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }
    pub fn floats(&mut self, v: &[f32]) {
        self.u32(v.len() as u32);
        self.0.reserve(v.len() * 4);
        for f in v {
            self.0.extend_from_slice(&f.to_le_bytes());
        }
    }
    pub fn u32s(&mut self, v: &[u32]) {
        self.u32(v.len() as u32);
        self.0.reserve(v.len() * 4);
        for n in v {
            self.0.extend_from_slice(&n.to_le_bytes());
        }
    }
}

pub(crate) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    pub fn at(&mut self) -> Option<(i32, i32, i32)> {
        let x = i32::from_le_bytes(self.take()?);
        let y = i32::from_le_bytes(self.take()?);
        let z = i32::from_le_bytes(self.take()?);
        Some((x, y, z))
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
    pub fn floats<const N: usize>(&mut self) -> Option<Vec<[f32; N]>> {
        let raw = self.words()?;
        Some(
            raw.chunks_exact(4 * N)
                .map(|b| {
                    std::array::from_fn(|i| {
                        f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]])
                    })
                })
                .collect(),
        )
    }
    pub fn u32s(&mut self) -> Option<Vec<u32>> {
        let raw = self.words()?;
        Some(raw.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect())
    }
    fn words(&mut self) -> Option<&'a [u8]> {
        let n = (self.u32()? as usize).checked_mul(4)?;
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }
}
