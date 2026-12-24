//! EncodingService (Base64, hashes, Zstandard) and the utf8 functions
//! Luau doesn't have yet (graphemes, normal forms).

use mlua::{Lua, ObjectLike, UserData, UserDataMethods, Value};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

const SERVICE: &str = "EncodingService";
const MOST: u64 = 1 << 30;

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

fn bytes(value: &Value, method: &str) -> mlua::Result<Vec<u8>> {
    match value {
        Value::Buffer(b) => Ok(b.to_vec()),
        _ => Err(err(format!("{method} expects a buffer"))),
    }
}

fn item_name(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => s.to_str().ok().map(|s| s.to_owned()),
        Value::Integer(n) => Some(n.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Table(t) => t.get("Name").ok(),
        Value::UserData(u) => u.get("Name").ok(),
        _ => None,
    }
}

fn hash(data: &[u8], algorithm: &Value) -> mlua::Result<Vec<u8>> {
    use sha2::Digest;
    Ok(match item_name(algorithm).as_deref() {
        Some("Blake2b" | "0") => blake2::Blake2b::<blake2::digest::consts::U32>::digest(data).to_vec(),
        Some("Blake3" | "1") => blake3::hash(data).as_bytes().to_vec(),
        Some("Md5" | "2") => md5::Md5::digest(data).to_vec(),
        Some("Sha1" | "3") => sha1::Sha1::digest(data).to_vec(),
        Some("Sha256" | "4") => sha2::Sha256::digest(data).to_vec(),
        _ => return Err(err("unknown HashAlgorithm")),
    })
}

fn zstd(algorithm: &Value) -> mlua::Result<()> {
    match item_name(algorithm).as_deref() {
        Some("Zstd" | "0") => Ok(()),
        _ => Err(err("unknown CompressionAlgorithm")),
    }
}

/// A Zstandard frame with its size written in, as the reference platform
/// needs to decompress it.
fn compress(data: &[u8]) -> Vec<u8> {
    let out = ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest);
    if out.len() < 6 || out[4] & 0xE3 != 0 {
        return out;
    }
    let mut framed = Vec::with_capacity(out.len() + 8);
    framed.extend_from_slice(&out[..4]);
    framed.push(out[4] | 0xC0);
    framed.push(out[5]);
    framed.extend_from_slice(&(data.len() as u64).to_le_bytes());
    framed.extend_from_slice(&out[6..]);
    framed
}

fn decompressed_size(data: &[u8]) -> Option<u64> {
    if data.get(..4)? != [0x28, 0xB5, 0x2F, 0xFD] {
        return None;
    }
    let d = *data.get(4)?;
    let single = d & 0x20 != 0;
    let at = 5 + usize::from(!single) + [0, 1, 2, 4][usize::from(d & 3)];
    let width = match (d >> 6, single) {
        (0, false) => return None,
        (0, true) => 1,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    let mut raw = [0u8; 8];
    raw[..width].copy_from_slice(data.get(at..at + width)?);
    let size = u64::from_le_bytes(raw) + if width == 2 { 256 } else { 0 };
    (size <= MOST).then_some(size)
}

fn decompress(data: &[u8]) -> mlua::Result<Vec<u8>> {
    let size = decompressed_size(data).ok_or_else(|| err("the compressed data has no valid size"))?;
    let mut out = Vec::with_capacity(size as usize);
    ruzstd::decoding::FrameDecoder::new()
        .decode_all_to_vec(data, &mut out)
        .map_err(|e| err(format!("could not decompress: {e}")))?;
    if out.len() as u64 != size {
        return Err(err("the compressed data's size is wrong"));
    }
    Ok(out)
}

pub(crate) struct EncodingService;

impl UserData for EncodingService {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Base64Encode", |lua, _, input: Value| {
            lua.create_buffer(data_encoding::BASE64.encode(&bytes(&input, "Base64Encode")?))
        });
        methods.add_method("Base64Decode", |lua, _, input: Value| {
            let data = bytes(&input, "Base64Decode")?;
            let decoded = data_encoding::BASE64.decode(&data).map_err(|_| err("invalid Base64 data"))?;
            lua.create_buffer(decoded)
        });
        methods.add_method("ComputeBufferHash", |lua, _, (input, algorithm): (Value, Value)| {
            lua.create_buffer(hash(&bytes(&input, "ComputeBufferHash")?, &algorithm)?)
        });
        methods.add_method("ComputeStringHash", |lua, _, (input, algorithm): (mlua::LuaString, Value)| {
            lua.create_string(hash(&input.as_bytes(), &algorithm)?)
        });
        methods.add_method(
            "CompressBuffer",
            |lua, _, (input, algorithm, level): (Value, Value, Option<i64>)| {
                zstd(&algorithm)?;
                if !(-7..=22).contains(&level.unwrap_or(1)) {
                    return Err(err("compression level must be from -7 to 22"));
                }
                lua.create_buffer(compress(&bytes(&input, "CompressBuffer")?))
            },
        );
        methods.add_method("DecompressBuffer", |lua, _, (input, algorithm): (Value, Value)| {
            zstd(&algorithm)?;
            lua.create_buffer(decompress(&bytes(&input, "DecompressBuffer")?)?)
        });
        methods.add_method("GetDecompressedBufferSize", |_, _, (input, algorithm): (Value, Value)| {
            zstd(&algorithm)?;
            Ok(decompressed_size(&bytes(&input, "GetDecompressedBufferSize")?))
        });
        crate::lenient::add_service_members(methods, SERVICE);
    }
}

pub(crate) fn get_service(lua: &Lua, name: &str) -> mlua::Result<Option<Value>> {
    Ok(match name {
        SERVICE => Some(Value::UserData(lua.create_userdata(EncodingService)?)),
        _ => None,
    })
}

fn char_start(text: &str, i: i64) -> mlua::Result<usize> {
    let len = text.len() as i64;
    let at = if i < 0 { len + i + 1 } else { i };
    if at < 1 || at > len + 1 {
        return Err(err("bad argument #2 to 'graphemes' (out of range)"));
    }
    Ok(at as usize - 1)
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let utf8: mlua::Table = lua.globals().get("utf8")?;
    let was_readonly = utf8.is_readonly();
    utf8.set_readonly(false);
    utf8.set(
        "nfcnormalize",
        lua.create_function(|_, s: mlua::LuaString| Ok(s.to_str()?.nfc().collect::<String>()))?,
    )?;
    utf8.set(
        "nfdnormalize",
        lua.create_function(|_, s: mlua::LuaString| Ok(s.to_str()?.nfd().collect::<String>()))?,
    )?;
    utf8.set(
        "graphemes",
        lua.create_function(|lua, (s, i, j): (mlua::LuaString, Option<i64>, Option<i64>)| {
            let text = s.to_str()?.to_owned();
            let from = char_start(&text, i.unwrap_or(1))?;
            let to = match j {
                Some(j) => char_start(&text, j)? + 1,
                None => text.len(),
            }
            .min(text.len());
            let mut spans = Vec::new();
            if from < to && text.is_char_boundary(from) {
                let end = (to..=text.len()).find(|e| text.is_char_boundary(*e)).unwrap_or(text.len());
                for (at, g) in text[from..end].grapheme_indices(true) {
                    spans.push((from + at + 1, from + at + g.len()));
                }
            }
            let next = std::cell::Cell::new(0usize);
            lua.create_function(move |_, ()| {
                let k = next.get();
                next.set(k + 1);
                Ok(match spans.get(k) {
                    Some(&(a, b)) => (Some(a), Some(b)),
                    None => (None, None),
                })
            })
        })?,
    )?;
    utf8.set_readonly(was_readonly);
    Ok(())
}
