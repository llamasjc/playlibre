//! Orders a mesh's triangles so the graphics chip reuses the corners it has
//! just shaded, then its corners in the order the triangles first use them,
//! so it reads them from memory front to back.

use bevy::mesh::{Indices, Mesh, PrimitiveTopology, VertexAttributeValues};

const CACHE: usize = 32;

pub(crate) fn order(mesh: &mut Mesh) {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return;
    }
    let (mut indices, small) = match mesh.indices() {
        Some(Indices::U16(i)) => (i.iter().map(|&i| i as u32).collect::<Vec<_>>(), true),
        Some(Indices::U32(i)) => (i.clone(), false),
        None => return,
    };
    let vertices = mesh.count_vertices();
    if indices.len() % 3 != 0 || indices.len() < 6 || indices.iter().any(|&i| i as usize >= vertices) {
        return;
    }
    indices = triangles(&indices, vertices);
    if !mesh.has_morph_targets() {
        let (remap, from) = first_use(&indices, vertices);
        for i in &mut indices {
            *i = remap[*i as usize];
        }
        for (_, values) in mesh.attributes_mut() {
            permute(values, &from);
        }
    }
    mesh.insert_indices(if small {
        Indices::U16(indices.iter().map(|&i| i as u16).collect())
    } else {
        Indices::U32(indices)
    });
}

fn vertex_score(at: Option<usize>, left: u32) -> f32 {
    if left == 0 {
        return -1.0;
    }
    let cached = match at {
        None => 0.0,
        Some(at) if at < 3 => 0.75,
        Some(at) => (1.0 - (at - 3) as f32 / (CACHE - 3) as f32).powf(1.5),
    };
    cached + 2.0 / (left as f32).sqrt()
}

/// Tom Forsyth's linear-speed vertex cache order.
pub(crate) fn triangles(indices: &[u32], vertices: usize) -> Vec<u32> {
    let count = indices.len() / 3;
    let mut left = vec![0u32; vertices];
    for &i in indices {
        left[i as usize] += 1;
    }
    let mut start = vec![0usize; vertices + 1];
    for v in 0..vertices {
        start[v + 1] = start[v] + left[v] as usize;
    }
    let mut of = vec![0u32; indices.len()];
    let mut filled = start.clone();
    for (t, tri) in indices.as_chunks::<3>().0.iter().enumerate() {
        for &v in tri {
            of[filled[v as usize]] = t as u32;
            filled[v as usize] += 1;
        }
    }
    let mut at: Vec<Option<usize>> = vec![None; vertices];
    let mut score: Vec<f32> = (0..vertices).map(|v| vertex_score(None, left[v])).collect();
    let mut done = vec![false; count];
    let mut cache: Vec<u32> = Vec::with_capacity(CACHE + 3);
    let mut out = Vec::with_capacity(indices.len());
    let mut best = None;
    let mut cursor = 0;
    while out.len() < indices.len() {
        let t = match best {
            Some(t) => t,
            None => {
                while done[cursor] {
                    cursor += 1;
                }
                cursor
            }
        };
        done[t] = true;
        let tri = &indices[t * 3..t * 3 + 3];
        out.extend_from_slice(tri);
        for &v in tri {
            let v = v as usize;
            let live = start[v] + left[v] as usize;
            if let Some(k) = of[start[v]..live].iter().position(|&o| o as usize == t) {
                of.swap(start[v] + k, live - 1);
            }
            left[v] -= 1;
        }
        let mut next: Vec<u32> = Vec::with_capacity(CACHE + 3);
        for &v in tri {
            if !next.contains(&v) {
                next.push(v);
            }
        }
        next.extend(cache.iter().filter(|v| !tri.contains(v)));
        for &v in next.iter().skip(CACHE) {
            at[v as usize] = None;
            score[v as usize] = vertex_score(None, left[v as usize]);
        }
        for (k, &v) in next.iter().enumerate().take(CACHE) {
            at[v as usize] = Some(k);
            score[v as usize] = vertex_score(Some(k), left[v as usize]);
        }
        best = None;
        let mut high = f32::MIN;
        for &v in &next {
            let v = v as usize;
            for &o in &of[start[v]..start[v] + left[v] as usize] {
                let o = o as usize;
                let s: f32 = indices[o * 3..o * 3 + 3].iter().map(|&w| score[w as usize]).sum();
                if s > high {
                    high = s;
                    best = Some(o);
                }
            }
        }
        next.truncate(CACHE);
        cache = next;
    }
    out
}

/// New index of each corner, and the old corner at each new index: corners
/// in the order the triangles first use them, unused ones last.
pub(crate) fn first_use(indices: &[u32], vertices: usize) -> (Vec<u32>, Vec<usize>) {
    let mut remap = vec![u32::MAX; vertices];
    let mut from = Vec::with_capacity(vertices);
    for i in indices.iter().map(|&i| i as usize).chain(0..vertices) {
        if remap[i] == u32::MAX {
            remap[i] = from.len() as u32;
            from.push(i);
        }
    }
    (remap, from)
}

fn permute(values: &mut VertexAttributeValues, from: &[usize]) {
    macro_rules! each {
        ($($kind:ident)*) => {
            match values {
                $(VertexAttributeValues::$kind(v) => *v = from.iter().map(|&i| v[i]).collect(),)*
            }
        };
    }
    each!(
        Uint8 Uint8x2 Uint8x4 Sint8 Sint8x2 Sint8x4 Unorm8 Unorm8x2 Unorm8x4 Snorm8 Snorm8x2 Snorm8x4
        Uint16 Uint16x2 Uint16x4 Sint16 Sint16x2 Sint16x4 Unorm16 Unorm16x2 Unorm16x4
        Snorm16 Snorm16x2 Snorm16x4 Float16 Float16x2 Float16x4 Float32 Float32x2 Float32x3 Float32x4
        Uint32 Uint32x2 Uint32x3 Uint32x4 Sint32 Sint32x2 Sint32x3 Sint32x4
        Float64 Float64x2 Float64x3 Float64x4 Unorm8x4Bgra Unorm10_10_10_2
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn misses(indices: &[u32], size: usize) -> usize {
        let mut fifo: std::collections::VecDeque<u32> = Default::default();
        let mut missed = 0;
        for &i in indices {
            if !fifo.contains(&i) {
                missed += 1;
                fifo.push_back(i);
                if fifo.len() > size {
                    fifo.pop_front();
                }
            }
        }
        missed
    }

    fn grid(n: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let a = y * (n + 1) + x;
                let b = a + n + 1;
                out.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        out
    }

    fn shuffled(indices: &[u32]) -> Vec<u32> {
        let mut tris: Vec<[u32; 3]> = indices.as_chunks::<3>().0.to_vec();
        let mut seed = 12345u64;
        for i in (1..tris.len()).rev() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            tris.swap(i, (seed >> 33) as usize % (i + 1));
        }
        tris.concat()
    }

    fn sorted(indices: &[u32]) -> Vec<[u32; 3]> {
        let mut tris: Vec<[u32; 3]> = indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let k = (0..3).min_by_key(|&k| t[k]).unwrap();
                [t[k], t[(k + 1) % 3], t[(k + 2) % 3]]
            })
            .collect();
        tris.sort();
        tris
    }

    #[test]
    fn keeps_every_triangle_and_its_winding() {
        let mesh = shuffled(&grid(40));
        assert_eq!(sorted(&triangles(&mesh, 41 * 41)), sorted(&mesh));
    }

    #[test]
    fn fewer_corners_shaded_again() {
        let mesh = shuffled(&grid(60));
        let before = misses(&mesh, 16);
        let after = misses(&triangles(&mesh, 61 * 61), 16);
        assert!(after * 2 < before, "{before} -> {after}");
        assert!((after as f32 / (mesh.len() / 3) as f32) < 0.8);
    }

    #[test]
    fn corners_follow_the_triangles() {
        let mesh = triangles(&shuffled(&grid(20)), 21 * 21 + 3);
        let (remap, from) = first_use(&mesh, 21 * 21 + 3);
        assert_eq!(from.len(), 21 * 21 + 3);
        let mut high = 0;
        for &i in &mesh {
            let n = remap[i as usize];
            assert!(n <= high + 1);
            high = high.max(n);
        }
        assert_eq!(&from[21 * 21..], &[441, 442, 443]);
    }

    #[test]
    fn mesh_looks_the_same() {
        use bevy::asset::RenderAssetUsages;
        let n = 12;
        let positions: Vec<[f32; 3]> =
            (0..(n + 1) * (n + 1)).map(|i| [(i % (n + 1)) as f32, (i / (n + 1)) as f32, 0.0]).collect();
        let indices = shuffled(&grid(n));
        let corners = |m: &Mesh| {
            let Some(VertexAttributeValues::Float32x3(p)) = m.attribute(Mesh::ATTRIBUTE_POSITION) else {
                panic!()
            };
            let mut tris: Vec<[[u32; 3]; 3]> = m
                .indices()
                .unwrap()
                .iter()
                .collect::<Vec<_>>()
                .as_chunks::<3>()
                .0
                .iter()
                .map(|t| {
                    let c = t.map(|i| p[i].map(|f| f as u32));
                    let k = (0..3).min_by_key(|&k| c[k]).unwrap();
                    [c[k], c[(k + 1) % 3], c[(k + 2) % 3]]
                })
                .collect();
            tris.sort();
            tris
        };
        let before = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_indices(Indices::U16(indices.iter().map(|&i| i as u16).collect()));
        let mut after = before.clone();
        order(&mut after);
        assert!(matches!(after.indices(), Some(Indices::U16(_))));
        assert_eq!(corners(&before), corners(&after));
    }
}
