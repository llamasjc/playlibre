const COLOR_TABLES: [[i32; 2]; 8] =
    [[2, 8], [5, 17], [9, 29], [13, 42], [18, 60], [24, 80], [33, 106], [47, 183]];

const ALPHA_TABLES: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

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

fn clamp(v: i32) -> i32 {
    v.clamp(0, 255)
}

fn half(flip: bool, i: usize) -> usize {
    let (x, y) = (i % 4, i / 4);
    usize::from(if flip { y >= 2 } else { x >= 2 })
}

fn average(block: &Block, flip: bool, side: usize) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    for (i, p) in block.iter().enumerate() {
        if half(flip, i) == side {
            for c in 0..3 {
                sum[c] += f32::from(p[c]);
            }
        }
    }
    sum.map(|s| s / 8.0)
}

fn quantize(v: f32, max: f32) -> i32 {
    (v * max / 255.0).round().clamp(0.0, max) as i32
}

fn widen5(c: i32) -> i32 {
    (c << 3) | (c >> 2)
}

struct Fit {
    table: usize,
    picks: [u8; 16],
    error: u32,
}

fn fit(block: &Block, flip: bool, side: usize, base: [i32; 3]) -> Fit {
    let mut pixels = [(0usize, 0i32); 8];
    let mut n = 0;
    for (i, p) in block.iter().enumerate() {
        if half(flip, i) == side && n < 8 {
            let sum: i32 = (0..3).map(|c| i32::from(p[c]) - base[c]).sum();
            pixels[n] = (i, sum);
            n += 1;
        }
    }
    let mut best = Fit { table: 0, picks: [0; 16], error: u32::MAX };
    for (table, [a, b]) in COLOR_TABLES.iter().enumerate() {
        let colors = [*a, *b, -*a, -*b].map(|m| base.map(|c| clamp(c + m)));
        let split = 3 * (a + b) / 2;
        let mut picks = [0u8; 16];
        let mut error = 0u32;
        for &(i, d) in &pixels[..n] {
            let k = match d {
                d if d >= split => 1,
                d if d >= 0 => 0,
                d if d > -split => 2,
                _ => 3,
            };
            picks[i] = k as u8;
            let p = block[i];
            let e: i32 = (0..3).map(|c| (colors[k][c] - i32::from(p[c])).pow(2)).sum();
            error += e as u32;
            if error >= best.error {
                break;
            }
        }
        if error < best.error {
            best = Fit { table, picks, error };
        }
    }
    best
}

fn color_block(block: &Block) -> [u8; 8] {
    let mut best: Option<(u32, [u8; 8])> = None;
    for flip in [false, true] {
        let avg = [average(block, flip, 0), average(block, flip, 1)];
        let q5 = avg.map(|a| a.map(|v| quantize(v, 31.0)));
        let delta: [i32; 3] = std::array::from_fn(|c| q5[1][c] - q5[0][c]);
        let differential = delta.iter().all(|d| (-4..=3).contains(d));
        let (bases, head) = if differential {
            let bases = q5.map(|q| q.map(widen5));
            let mut head = [0u8; 3];
            for c in 0..3 {
                head[c] = ((q5[0][c] << 3) | (delta[c] & 7)) as u8;
            }
            (bases, head)
        } else {
            let q4 = avg.map(|a| a.map(|v| quantize(v, 15.0)));
            let mut head = [0u8; 3];
            for c in 0..3 {
                head[c] = ((q4[0][c] << 4) | q4[1][c]) as u8;
            }
            (q4.map(|q| q.map(|c| c * 17)), head)
        };
        let fits = [fit(block, flip, 0, bases[0]), fit(block, flip, 1, bases[1])];
        let error = fits[0].error + fits[1].error;
        if best.as_ref().is_some_and(|(e, _)| *e <= error) {
            continue;
        }
        let mut bits = 0u32;
        #[allow(clippy::needless_range_loop)]
        for i in 0..16 {
            let k = u32::from(fits[half(flip, i)].picks[i]);
            let n = (i % 4) * 4 + i / 4;
            bits |= (k & 1) << n;
            bits |= (k >> 1) << (n + 16);
        }
        let mut out = [0u8; 8];
        out[..3].copy_from_slice(&head);
        out[3] = ((fits[0].table as u8) << 5)
            | ((fits[1].table as u8) << 2)
            | (u8::from(differential) << 1)
            | u8::from(flip);
        out[4..6].copy_from_slice(&((bits >> 16) as u16).to_be_bytes());
        out[6..].copy_from_slice(&(bits as u16).to_be_bytes());
        best = Some((error, out));
    }
    best.map(|(_, out)| out).unwrap_or_default()
}

fn alpha_block(block: &Block) -> [u8; 8] {
    let (low, high) = block.iter().fold((255, 0), |(l, h), p| (p[3].min(l), p[3].max(h)));
    if low == high {
        return [low, 0, 0, 0, 0, 0, 0, 0];
    }
    let mut best = (u32::MAX, [0u8; 8]);
    for (table, mods) in ALPHA_TABLES.iter().enumerate() {
        let range = mods[7] - mods[3];
        let mult = (i32::from(high - low) + range - 1) / range;
        for mult in [mult - 1, mult, mult + 1] {
            if !(1..=15).contains(&mult) {
                continue;
            }
            let center = (i32::from(low) + i32::from(high)) / 2 - (mods[7] + mods[3]) * mult / 2;
            for base in [center - 1, center, center + 1] {
                let base = clamp(base);
                let mut error = 0u32;
                let mut bits = 0u64;
                for (i, p) in block.iter().enumerate() {
                    let a = i32::from(p[3]);
                    let (k, e) = mods
                        .iter()
                        .enumerate()
                        .map(|(k, m)| (k, (clamp(base + m * mult) - a).unsigned_abs().pow(2)))
                        .min_by_key(|&(_, e)| e)
                        .unwrap_or((0, 0));
                    error += e;
                    let n = (i % 4) * 4 + i / 4;
                    bits |= (k as u64) << (45 - 3 * n);
                }
                if error < best.0 {
                    let mut out = [0u8; 8];
                    out[0] = base as u8;
                    out[1] = ((mult as u8) << 4) | table as u8;
                    out[2..].copy_from_slice(&bits.to_be_bytes()[2..]);
                    best = (error, out);
                }
            }
        }
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(data: &[u8], width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut out = vec![0u32; (width * height) as usize];
        if alpha {
            texture2ddecoder::decode_etc2_rgba8(data, width as usize, height as usize, &mut out).unwrap();
        } else {
            texture2ddecoder::decode_etc2_rgb(data, width as usize, height as usize, &mut out).unwrap();
        }
        out.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect()
    }

    fn worst(a: &[u8], b: &[u8], channels: std::ops::Range<usize>) -> i32 {
        a.chunks(4)
            .zip(b.chunks(4))
            .flat_map(|(p, q)| channels.clone().map(move |c| (i32::from(p[c]) - i32::from(q[c])).abs()))
            .max()
            .unwrap_or(0)
    }

    fn picture(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let a = if x < width / 2 { 255 } else { (y * 255 / height) as u8 };
                data.extend([(x * 255 / width) as u8, (y * 255 / height) as u8, 90, a]);
            }
        }
        data
    }

    #[test]
    fn flat_colours_stay_close() {
        for c in [[0u8, 0, 0, 255], [255, 255, 255, 255], [200, 30, 120, 77], [13, 140, 250, 0]] {
            let data = [c; 16].concat();
            let back = unpack(&encode(&data, 4, 4, true), 4, 4, true);
            assert!(worst(&data, &back, 0..3) <= 6, "{c:?} {:?}", &back[..4]);
            assert_eq!(worst(&data, &back, 3..4), 0, "{c:?}");
        }
    }

    #[test]
    fn gradients_stay_close() {
        let (w, h) = (64, 32);
        let data = picture(w, h);
        let packed = encode(&data, w, h, true);
        assert_eq!(packed.len(), (w * h) as usize);
        let back = unpack(&packed, w, h, true);
        assert!(worst(&data, &back, 0..3) <= 16, "{}", worst(&data, &back, 0..3));
        assert!(worst(&data, &back, 3..4) <= 8, "{}", worst(&data, &back, 3..4));
        let solid = encode(&data, w, h, false);
        assert_eq!(solid.len(), (w * h / 2) as usize);
        assert!(worst(&data, &unpack(&solid, w, h, false), 0..3) <= 16);
    }

    #[test]
    fn sharp_edges_pick_the_right_half() {
        let mut data = Vec::new();
        for _ in 0..4 {
            for x in 0..4 {
                data.extend(if x < 2 { [250, 10, 10, 255] } else { [10, 10, 250, 255] });
            }
        }
        let back = unpack(&encode(&data, 4, 4, false), 4, 4, false);
        assert!(worst(&data, &back, 0..3) <= 24, "{back:?}");
    }

    #[test]
    fn small_levels_fill_a_whole_block() {
        let data = [[40u8, 80, 160, 255]; 2].concat();
        assert_eq!(encode(&data, 2, 1, false).len(), 8);
        assert_eq!(encode(&data, 1, 2, true).len(), 16);
    }
}
