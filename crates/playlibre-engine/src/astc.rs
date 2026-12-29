#![allow(unsafe_code)]

use std::cell::RefCell;

use ctt_astcenc::bindings::{astcenc_image, astcenc_type_ASTCENC_TYPE_U8};
use ctt_astcenc::{Context, Flags, Preset, Profile, Swizzle, config_init};

pub const BLOCK: u32 = 6;

thread_local! {
    static CONTEXTS: RefCell<[Option<Context>; 2]> = const { RefCell::new([None, None]) };
}

fn context(alpha: bool) -> Option<Context> {
    let mut flags = Flags::USE_DECODE_UNORM8;
    if alpha {
        flags |= Flags::USE_ALPHA_WEIGHT;
    }
    let config = config_init(Profile::LdrSrgb, BLOCK, BLOCK, 1, Preset::Fastest, flags).ok()?;
    Context::new(&config).ok()
}

pub fn size(width: u32, height: u32) -> usize {
    (width.div_ceil(BLOCK) * height.div_ceil(BLOCK)) as usize * 16
}

pub fn encode(pixels: &[u8], width: u32, height: u32, alpha: bool) -> Option<Vec<u8>> {
    if pixels.len() != (width * height * 4) as usize || width == 0 || height == 0 {
        return None;
    }
    CONTEXTS.with_borrow_mut(|contexts| {
        let slot = &mut contexts[usize::from(alpha)];
        if slot.is_none() {
            *slot = context(alpha);
        }
        let context = slot.as_mut()?;
        let mut plane = pixels.as_ptr().cast_mut().cast::<std::ffi::c_void>();
        let mut image = astcenc_image {
            dim_x: width,
            dim_y: height,
            dim_z: 1,
            data_type: astcenc_type_ASTCENC_TYPE_U8,
            data: &raw mut plane,
        };
        let mut out = vec![0u8; size(width, height)];
        let done = context.compress(&mut image, Swizzle::IDENTITY, &mut out);
        let _ = context.compress_reset();
        done.ok()?;
        Some(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(data: &[u8], width: u32, height: u32) -> Vec<u32> {
        let mut out = vec![0u32; (width * height) as usize];
        texture2ddecoder::decode_astc(data, width as usize, height as usize, 6, 6, &mut out).unwrap();
        out
    }

    #[test]
    fn blocks_come_back_close() {
        let (w, h) = (36u32, 30u32);
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend_from_slice(&[(x * 7) as u8, (y * 8) as u8, 120, 255]);
            }
        }
        let data = encode(&pixels, w, h, false).unwrap();
        assert_eq!(data.len(), 6 * 5 * 16);
        let back = decode(&data, w, h);
        for (i, p) in back.iter().enumerate() {
            let [b, g, r, a] = p.to_le_bytes();
            let want = &pixels[i * 4..i * 4 + 4];
            assert!(
                r.abs_diff(want[0]) <= 16 && g.abs_diff(want[1]) <= 16 && b.abs_diff(want[2]) <= 16,
                "{i}"
            );
            assert_eq!(a, 255);
        }
    }

    #[test]
    fn see_through_stays_see_through() {
        let mut pixels = Vec::new();
        for i in 0..64u32 {
            pixels.extend_from_slice(&[200, 40, 40, if i % 8 < 4 { 0 } else { 255 }]);
        }
        let back = decode(&encode(&pixels, 8, 8, true).unwrap(), 8, 8);
        for (i, p) in back.iter().enumerate() {
            let a = p.to_le_bytes()[3];
            assert!(a.abs_diff(pixels[i * 4 + 3]) <= 16, "{i}: {a}");
        }
    }
}
