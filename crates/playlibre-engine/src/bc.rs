type Block = [[u8; 4]; 16];

pub fn encode(pixels: &[u8], width: u32, height: u32, alpha: bool) -> Vec<u8> {
    let (bw, bh) = (width.div_ceil(4), height.div_ceil(4));
    let mut out = Vec::with_capacity((bw * bh) as usize * if alpha { 16 } else { 8 });
    for by in 0..bh {
        for bx in 0..bw {
            let mut block = [[0u8; 4]; 16];
            for (i, p) in block.iter_mut().enumerate() {
                let x = (bx * 4 + (i as u32 % 4)).min(width - 1);
                let y = (by * 4 + (i as u32 / 4)).min(height - 1);
                let at = ((y * width + x) * 4) as usize;
                p.copy_from_slice(&pixels[at..at + 4]);
            }
            if alpha {
                out.extend_from_slice(&alpha_block(&block));
            }
            out.extend_from_slice(&color_block(&block));
        }
    }
    out
}

const WEIGHTS: [f32; 3] = [0.3, 0.59, 0.11];

fn pack565(c: [f32; 3]) -> u16 {
    let r = (c[0] * 31.0 / 255.0).round().clamp(0.0, 31.0) as u16;
    let g = (c[1] * 63.0 / 255.0).round().clamp(0.0, 63.0) as u16;
    let b = (c[2] * 31.0 / 255.0).round().clamp(0.0, 31.0) as u16;
    (r << 11) | (g << 5) | b
}

fn unpack565(c: u16) -> [f32; 3] {
    let (r, g, b) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
    [(r << 3 | r >> 2) as f32, (g << 2 | g >> 4) as f32, (b << 3 | b >> 2) as f32]
}

fn palette(c0: u16, c1: u16) -> [[f32; 3]; 4] {
    let (a, b) = (unpack565(c0), unpack565(c1));
    [
        a,
        b,
        std::array::from_fn(|c| (2.0 * a[c] + b[c]) / 3.0),
        std::array::from_fn(|c| (a[c] + 2.0 * b[c]) / 3.0),
    ]
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|c| WEIGHTS[c] * (a[c] - b[c]).powi(2)).sum()
}

fn pick(points: &[[f32; 3]; 16], c0: u16, c1: u16) -> (f32, u32) {
    let colors = palette(c0, c1);
    let mut error = 0.0;
    let mut bits = 0;
    for (i, p) in points.iter().enumerate() {
        let (k, e) = colors
            .iter()
            .enumerate()
            .map(|(k, c)| (k, distance(*p, *c)))
            .fold((0, f32::MAX), |best, x| if x.1 < best.1 { x } else { best });
        error += e;
        bits |= (k as u32) << (2 * i);
    }
    (error, bits)
}

fn axis(points: &[[f32; 3]; 16], mean: [f32; 3]) -> [f32; 3] {
    let mut cov = [0.0f32; 6];
    for p in points {
        let d: [f32; 3] = std::array::from_fn(|c| p[c] - mean[c]);
        cov[0] += d[0] * d[0];
        cov[1] += d[0] * d[1];
        cov[2] += d[0] * d[2];
        cov[3] += d[1] * d[1];
        cov[4] += d[1] * d[2];
        cov[5] += d[2] * d[2];
    }
    let mut v = [cov[0], cov[3], cov[5]];
    let top = v.iter().cloned().fold(0.0, f32::max);
    if top <= 0.0 {
        return [0.0; 3];
    }
    v = if top == cov[0] {
        [1.0, 0.0, 0.0]
    } else if top == cov[3] {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    for _ in 0..8 {
        let n = [
            cov[0] * v[0] + cov[1] * v[1] + cov[2] * v[2],
            cov[1] * v[0] + cov[3] * v[1] + cov[4] * v[2],
            cov[2] * v[0] + cov[4] * v[1] + cov[5] * v[2],
        ];
        let len = n.iter().map(|x| x * x).sum::<f32>().sqrt();
        if len <= 0.0 {
            break;
        }
        v = n.map(|x| x / len);
    }
    v
}

fn refine(points: &[[f32; 3]; 16], bits: u32) -> Option<(u16, u16)> {
    const AT: [f32; 4] = [0.0, 1.0, 1.0 / 3.0, 2.0 / 3.0];
    let (mut aa, mut bb, mut ab) = (0.0f32, 0.0f32, 0.0f32);
    let (mut ax, mut bx) = ([0.0f32; 3], [0.0f32; 3]);
    for (i, p) in points.iter().enumerate() {
        let t = AT[((bits >> (2 * i)) & 3) as usize];
        let s = 1.0 - t;
        aa += s * s;
        bb += t * t;
        ab += s * t;
        for c in 0..3 {
            ax[c] += s * p[c];
            bx[c] += t * p[c];
        }
    }
    let det = aa * bb - ab * ab;
    if det.abs() < 1e-6 {
        return None;
    }
    let a: [f32; 3] = std::array::from_fn(|c| (ax[c] * bb - bx[c] * ab) / det);
    let b: [f32; 3] = std::array::from_fn(|c| (bx[c] * aa - ax[c] * ab) / det);
    Some((pack565(a), pack565(b)))
}

fn ordered(c0: u16, c1: u16, bits: u32) -> [u8; 8] {
    let (c0, c1, bits) = if c0 < c1 { (c1, c0, bits ^ 0x5555_5555) } else { (c0, c1, bits) };
    let bits = if c0 == c1 { 0 } else { bits };
    let mut out = [0u8; 8];
    out[..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..].copy_from_slice(&bits.to_le_bytes());
    out
}

fn color_block(block: &Block) -> [u8; 8] {
    let points: [[f32; 3]; 16] = block.map(|p| [p[0], p[1], p[2]].map(f32::from));
    let mean: [f32; 3] = std::array::from_fn(|c| points.iter().map(|p| p[c]).sum::<f32>() / 16.0);
    let dir = axis(&points, mean);
    let along = |p: &[f32; 3]| (0..3).map(|c| (p[c] - mean[c]) * dir[c]).sum::<f32>();
    let (low, high) = points.iter().map(along).fold((f32::MAX, f32::MIN), |(l, h), t| (l.min(t), h.max(t)));
    let inset = (high - low) / 16.0;
    let end = |t: f32| std::array::from_fn(|c| mean[c] + dir[c] * t);
    let (mut c0, mut c1) = (pack565(end(high - inset)), pack565(end(low + inset)));
    let (mut error, mut bits) = pick(&points, c0, c1);
    for _ in 0..2 {
        let Some((a, b)) = refine(&points, bits) else { break };
        let (e, k) = pick(&points, a, b);
        if e >= error {
            break;
        }
        (c0, c1, error, bits) = (a, b, e, k);
    }
    ordered(c0, c1, bits)
}

fn alpha_values(a0: u8, a1: u8) -> [i32; 8] {
    let (a, b) = (i32::from(a0), i32::from(a1));
    if a0 > a1 {
        std::array::from_fn(|k| match k {
            0 => a,
            1 => b,
            _ => ((8 - k as i32) * a + (k as i32 - 1) * b) / 7,
        })
    } else {
        std::array::from_fn(|k| match k {
            0 => a,
            1 => b,
            6 => 0,
            7 => 255,
            _ => ((6 - k as i32) * a + (k as i32 - 1) * b) / 5,
        })
    }
}

fn alpha_fit(block: &Block, a0: u8, a1: u8) -> (u32, u64) {
    let values = alpha_values(a0, a1);
    let mut error = 0;
    let mut bits = 0u64;
    for (i, p) in block.iter().enumerate() {
        let a = i32::from(p[3]);
        let (k, e) = values
            .iter()
            .enumerate()
            .map(|(k, v)| (k, (v - a).pow(2) as u32))
            .fold((0, u32::MAX), |best, x| if x.1 < best.1 { x } else { best });
        error += e;
        bits |= (k as u64) << (3 * i);
    }
    (error, bits)
}

fn alpha_block(block: &Block) -> [u8; 8] {
    let (low, high) = block.iter().fold((255u8, 0u8), |(l, h), p| (p[3].min(l), p[3].max(h)));
    let mut out = [0u8; 8];
    if low == high {
        out[0] = low;
        out[1] = low;
        return out;
    }
    let mut best = (high, low, alpha_fit(block, high, low));
    let inner = block.iter().map(|p| p[3]).filter(|&a| a != 0 && a != 255);
    let (il, ih) = inner.fold((255u8, 0u8), |(l, h), a| (a.min(l), a.max(h)));
    if il <= ih && (low == 0 || high == 255) {
        let fit = alpha_fit(block, il, ih);
        if fit.0 < best.2.0 {
            best = (il, ih, fit);
        }
    }
    let (a0, a1, (_, bits)) = best;
    out[0] = a0;
    out[1] = a1;
    out[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_color(b: &[u8]) -> [[f32; 3]; 16] {
        let c0 = u16::from_le_bytes([b[0], b[1]]);
        let c1 = u16::from_le_bytes([b[2], b[3]]);
        let bits = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        assert!(c0 > c1 || bits == 0);
        let colors = palette(c0, c1);
        std::array::from_fn(|i| colors[((bits >> (2 * i)) & 3) as usize])
    }

    fn decode_alpha(b: &[u8]) -> [i32; 16] {
        let values = alpha_values(b[0], b[1]);
        let mut raw = [0u8; 8];
        raw[..6].copy_from_slice(&b[2..8]);
        let bits = u64::from_le_bytes(raw);
        std::array::from_fn(|i| values[((bits >> (3 * i)) & 7) as usize])
    }

    #[test]
    fn gradients_stay_close() {
        let mut pixels = Vec::new();
        for y in 0..8u32 {
            for x in 0..8u32 {
                let t = x * 3 + y;
                pixels.extend_from_slice(&[(t * 4) as u8, (t * 2 + 30) as u8, (200 - t * 2) as u8, 255]);
            }
        }
        let out = encode(&pixels, 8, 8, false);
        assert_eq!(out.len(), 4 * 8);
        for (n, b) in out.chunks(8).enumerate() {
            let (bx, by) = (n as u32 % 2, n as u32 / 2);
            for (i, c) in decode_color(b).iter().enumerate() {
                let (x, y) = (bx * 4 + i as u32 % 4, by * 4 + i as u32 / 4);
                let at = ((y * 8 + x) * 4) as usize;
                for k in 0..3 {
                    assert!((c[k] - f32::from(pixels[at + k])).abs() <= 8.0, "{c:?} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn flat_colour_and_alpha_are_exact_enough() {
        let pixels = [[90u8, 120, 30, 77]; 16].concat();
        let out = encode(&pixels, 4, 4, true);
        assert_eq!(out.len(), 16);
        assert!(decode_alpha(&out[..8]).iter().all(|&a| a == 77));
        for c in decode_color(&out[8..]) {
            assert!((c[0] - 90.0).abs() <= 4.0 && (c[1] - 120.0).abs() <= 2.0 && (c[2] - 30.0).abs() <= 4.0);
        }
    }

    #[test]
    fn cutout_alpha_keeps_its_edges() {
        let pixels: Vec<u8> = (0..16).flat_map(|i| [255, 255, 255, [0, 255, 128, 200][i % 4]]).collect();
        let out = encode(&pixels, 4, 4, true);
        let alpha = decode_alpha(&out[..8]);
        for (i, a) in alpha.iter().enumerate() {
            assert!((a - i32::from(pixels[i * 4 + 3])).abs() <= 3, "{alpha:?}");
        }
    }
}
