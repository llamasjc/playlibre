//! A host's world updates read straight into operations, with no JSON
//! values built on the way.

use std::fmt;

use playlibre_instance::serde_json::{self, Value as Json};
use playlibre_instance::{
    ClassKind, Color3, EnumKind, EnumValue, Property, PropertyValue, UDim, UDim2, Vec2, Vec3, place,
};
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

/// What an operation does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    Create {
        host: u64,
        class: ClassKind,
        name: String,
        parent: Option<u64>,
    },
    Update {
        host: u64,
        name: Option<String>,
        parent: Option<Option<u64>>,
    },
    Delete(u64),
    /// Missing its id or of a class this copy doesn't know.
    Broken,
}

/// A property as sent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Field {
    Value(PropertyValue),
    /// A link, by the host's id.
    Link(Option<u64>),
}

/// One operation from the host.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InOp {
    pub(crate) kind: Kind,
    pub(crate) props: Vec<(Property, Field)>,
    pub(crate) attributes: Vec<(String, Option<PropertyValue>)>,
    pub(crate) extras: Vec<(String, Option<PropertyValue>)>,
    pub(crate) tags: Option<Vec<String>>,
    pub(crate) voxels: Option<String>,
    pub(crate) voxel_patch: Option<String>,
}

impl InOp {
    /// The `Vec3` it sets `property` to, if it does.
    pub(crate) fn vec3(&self, property: Property) -> Option<Vec3> {
        self.props.iter().find_map(|(p, f)| match f {
            Field::Value(PropertyValue::Vec3(v)) if *p == property => Some(*v),
            _ => None,
        })
    }

    /// Whether it moves or turns its instance.
    pub(crate) fn moves(&self) -> bool {
        self.props.iter().any(|(p, _)| matches!(p, Property::Position | Property::Orientation))
    }
}

/// A `rep` message's operations.
#[derive(Debug, Default)]
pub(crate) struct Rep {
    pub(crate) ops: Vec<InOp>,
}

/// `line`'s operations when it is a `rep` message as hosts write them
/// (`{"t":"rep","ops":[...]}`); `None` for any other message.
pub(crate) fn read(line: &[u8]) -> Option<Result<Rep, serde_json::Error>> {
    line.starts_with(b"{\"t\":\"rep\",").then(|| serde_json::from_slice(line))
}

/// The operations of a `rep` message already read as JSON.
pub(crate) fn from_json(ops: Json) -> Vec<InOp> {
    match ops {
        Json::Array(ops) => ops.into_iter().filter_map(|op| serde_json::from_value(op).ok()).collect(),
        _ => Vec::new(),
    }
}

impl<'de> serde::Deserialize<'de> for Rep {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Rep;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a rep message")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Rep, A::Error> {
                let mut rep = Rep::default();
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if key == "ops" {
                        rep.ops = map.next_value::<Ops>()?.0;
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(rep)
            }
        }
        d.deserialize_map(V)
    }
}

/// A list of operations, skipping any that don't read.
struct Ops(Vec<InOp>);

impl<'de> serde::Deserialize<'de> for Ops {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ops;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a list of operations")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Ops, A::Error> {
                let mut ops = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
                while let Some(op) = seq.next_element::<InOp>()? {
                    ops.push(op);
                }
                Ok(Ops(ops))
            }
        }
        d.deserialize_seq(V)
    }
}

impl<'de> serde::Deserialize<'de> for InOp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(OpVisitor)
    }
}

struct OpVisitor;

impl<'de> Visitor<'de> for OpVisitor {
    type Value = InOp;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an operation")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<InOp, A::Error> {
        let (mut c, mut u, mut del) = (None, None, None);
        let mut class: Option<Option<ClassKind>> = None;
        let mut name: Option<String> = None;
        let mut parent: Option<Option<u64>> = None;
        let mut op = InOp {
            kind: Kind::Broken,
            props: Vec::new(),
            attributes: Vec::new(),
            extras: Vec::new(),
            tags: None,
            voxels: None,
            voxel_patch: None,
        };
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            match &*key {
                "c" => c = map.next_value::<Id>()?.0,
                "u" => u = map.next_value::<Id>()?.0,
                "d" => del = map.next_value::<Id>()?.0,
                "k" => {
                    class = Some(map.next_value::<Raw>()?.text().and_then(|k| ClassKind::from_file_name(&k)))
                }
                "n" => name = map.next_value::<Raw>()?.text(),
                "p" => parent = Some(map.next_value::<Id>()?.0),
                "v" => op.props = map.next_value::<Props>()?.0,
                "a" => op.attributes = map.next_value::<Attributes>()?.0,
                "e" => op.extras = map.next_value::<Attributes>()?.0,
                "g" => {
                    let tags: Json = map.next_value()?;
                    op.tags = tags
                        .as_array()
                        .map(|t| t.iter().filter_map(Json::as_str).map(str::to_owned).collect());
                }
                "x" => op.voxels = map.next_value::<Raw>()?.text(),
                "xs" => op.voxel_patch = map.next_value::<Raw>()?.text(),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        op.kind = if let Some(host) = c {
            match class {
                Some(Some(class)) => Kind::Create {
                    host,
                    class,
                    name: name.unwrap_or_else(|| "Instance".to_owned()),
                    parent: parent.flatten(),
                },
                // A creation of an unknown class can still update one we have.
                _ => Kind::Update { host, name, parent },
            }
        } else if let Some(host) = u {
            Kind::Update { host, name, parent }
        } else if let Some(host) = del {
            Kind::Delete(host)
        } else {
            Kind::Broken
        };
        Ok(op)
    }
}

/// An id as sent: a whole number, or anything else for none.
struct Id(Option<u64>);

impl<'de> serde::Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Id(match Raw::deserialize(d)? {
            Raw::Whole(n) => Some(n),
            _ => None,
        }))
    }
}

/// A property value as sent, before its property says what it is.
enum Raw {
    Bool(bool),
    Whole(u64),
    Number(f64),
    Text(String),
    Floats { len: usize, xs: [f32; 4], ok: bool },
    Link(Option<u64>),
    Other,
}

impl Raw {
    fn text(self) -> Option<String> {
        match self {
            Raw::Text(s) => Some(s),
            _ => None,
        }
    }
}

impl<'de> serde::Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(RawVisitor)
    }
}

struct RawVisitor;

impl<'de> Visitor<'de> for RawVisitor {
    type Value = Raw;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Raw, E> {
        Ok(Raw::Bool(v))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Raw, E> {
        Ok(Raw::Whole(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Raw, E> {
        Ok(Raw::Number(v as f64))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Raw, E> {
        Ok(Raw::Number(v))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<Raw, E> {
        Ok(Raw::Text(v.to_owned()))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<Raw, E> {
        Ok(Raw::Text(v))
    }
    fn visit_unit<E: de::Error>(self) -> Result<Raw, E> {
        Ok(Raw::Other)
    }
    fn visit_none<E: de::Error>(self) -> Result<Raw, E> {
        Ok(Raw::Other)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Raw, A::Error> {
        let mut xs = [0f32; 4];
        let mut len = 0;
        let mut ok = true;
        while let Some(x) = seq.next_element::<Raw>()? {
            match x {
                Raw::Number(n) if len < 4 => xs[len] = n as f32,
                Raw::Whole(n) if len < 4 => xs[len] = n as f32,
                Raw::Text(word) if len < 4 => match place::endless_from_word(&word) {
                    Some(n) => xs[len] = n as f32,
                    None => ok = false,
                },
                _ => ok = false,
            }
            len += 1;
        }
        Ok(Raw::Floats { len, xs, ok })
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Raw, A::Error> {
        let mut link = None;
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            if key == "$i" {
                link = map.next_value::<Id>()?.0;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(Raw::Link(link))
    }
}

/// `raw` as a value of `property`'s kind, as [`place::value_from_json`] reads it.
fn value_of(property: Property, raw: Raw) -> Option<PropertyValue> {
    if let Some(kind) = property.enum_kind() {
        let Raw::Text(text) = raw else { return None };
        return kind.from_file_name(&text).map(PropertyValue::Enum);
    }
    let floats = |want: usize| match raw {
        Raw::Floats { len, xs, ok: true } if len == want => Some(xs),
        _ => None,
    };
    Some(match property.expected_kind() {
        "bool" => match raw {
            Raw::Bool(b) => PropertyValue::Bool(b),
            _ => return None,
        },
        "number" => match raw {
            Raw::Number(n) => PropertyValue::Number(n),
            Raw::Whole(n) => PropertyValue::Number(n as f64),
            Raw::Text(word) => PropertyValue::Number(place::endless_from_word(&word)?),
            _ => return None,
        },
        "string" => match raw {
            Raw::Text(s) => PropertyValue::String(s),
            _ => return None,
        },
        "Vec3" => {
            let [x, y, z, _] = floats(3)?;
            if ![x, y, z].iter().all(|n| n.is_finite()) && !place::may_be_endless(property) {
                return None;
            }
            PropertyValue::Vec3(Vec3::new(x, y, z))
        }
        "Color3" => {
            let [r, g, b, _] = floats(3)?;
            PropertyValue::Color3(Color3::new(r, g, b))
        }
        "Vec2" => {
            let [x, y, _, _] = floats(2)?;
            PropertyValue::Vec2(Vec2::new(x, y))
        }
        "UDim2" => {
            let [a, b, c, d] = floats(4)?;
            PropertyValue::UDim2(UDim2::new(a, b, c, d))
        }
        "UDim" => {
            let [a, b, _, _] = floats(2)?;
            PropertyValue::UDim(UDim::new(a, b))
        }
        _ => return None,
    })
}

/// The `v` map: each property with its value read by the property's kind.
struct Props(Vec<(Property, Field)>);

impl<'de> serde::Deserialize<'de> for Props {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Props;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("properties")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Props, A::Error> {
                let mut props = Vec::new();
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    let Some(property) = Property::from_file_name(&key) else {
                        map.next_value::<IgnoredAny>()?;
                        continue;
                    };
                    let raw = map.next_value::<Raw>()?;
                    if property.expected_kind() == "ref" {
                        let link = match raw {
                            Raw::Link(link) => link,
                            _ => None,
                        };
                        props.push((property, Field::Link(link)));
                    } else if let Some(value) = value_of(property, raw) {
                        props.push((property, Field::Value(value)));
                    }
                }
                Ok(Props(props))
            }
        }
        d.deserialize_map(V)
    }
}

/// The `a` and `e` maps: `null` for one removed.
struct Attributes(Vec<(String, Option<PropertyValue>)>);

impl<'de> serde::Deserialize<'de> for Attributes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Attributes;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("attributes")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Attributes, A::Error> {
                let mut found = Vec::new();
                while let Some(name) = map.next_key::<String>()? {
                    let value = map.next_value::<AttributeSeed>()?;
                    found.push((name, value.0));
                }
                Ok(Attributes(found))
            }
        }
        d.deserialize_map(V)
    }
}

struct AttributeSeed(Option<PropertyValue>);

impl<'de> serde::Deserialize<'de> for AttributeSeed {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let json = Json::deserialize(d)?;
        Ok(AttributeSeed(place::attribute_from_json(&json)))
    }
}

/// The first byte of operations written as bytes (see [`write`]).
pub(crate) const MARK: u8 = 0x03;

/// `ops` as bytes: shorter than JSON and read without parsing text. Names,
/// classes, properties and strings go once a line and by number after.
pub(crate) fn write(ops: &[InOp]) -> Vec<u8> {
    let mut w = Writer { out: Vec::with_capacity(48 * ops.len() + 16), ..Writer::default() };
    let ops: Vec<&InOp> = ops.iter().filter(|op| op.kind != Kind::Broken).collect();
    w.uint(ops.len() as u64);
    for op in ops {
        w.op(op);
    }
    let mut out = Vec::with_capacity(w.out.len() + 4 * w.floats.len() + 12);
    out.push(MARK);
    let body = std::mem::take(&mut w.out);
    w.uint(w.floats.len() as u64);
    out.append(&mut w.out);
    out.extend_from_slice(&body);
    for x in &w.floats {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

const NAME: u8 = 1;
const PARENT: u8 = 2;
const PROPS: u8 = 4;
const ATTRIBUTES: u8 = 8;
const EXTRAS: u8 = 16;
const TAGS: u8 = 32;
const VOXELS: u8 = 64;
const PATCH: u8 = 128;

const NONE: u8 = 0;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const F64: u8 = 3;
const F32: u8 = 4;
const WHOLE: u8 = 5;
const TEXT: u8 = 6;
const VEC3: u8 = 7;
const BYTE_COLOR: u8 = 8;
const COLOR: u8 = 9;
const ENUM: u8 = 10;
const NO_REF: u8 = 11;
const REF: u8 = 12;
const VEC2: u8 = 13;
const UDIM2: u8 = 14;
const UDIM: u8 = 15;
const NO_LINK: u8 = 16;
const LINK: u8 = 17;
const VEC3_EIGHTHS: u8 = 18;

fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn unzigzag(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

/// A whole number of eighths this size or less, as it is sent.
fn eighths(x: f32) -> Option<i64> {
    let n = x * 8.0;
    (n.fract() == 0.0 && n.abs() <= 1.0e7 && !(x == 0.0 && x.is_sign_negative())).then_some(n as i64)
}

/// Strings this short are looked for again; longer ones are written each time.
const SHARED_TEXT: usize = 64;

#[derive(Default)]
struct Writer<'a> {
    out: Vec<u8>,
    floats: Vec<f32>,
    host: u64,
    texts: bevy::platform::collections::HashMap<&'a str, u64>,
    count: u64,
}

impl<'a> Writer<'a> {
    fn uint(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.out.push(n as u8 | 0x80);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn int(&mut self, n: i64) {
        self.uint(zigzag(n));
    }

    fn text(&mut self, text: &'a str) {
        if let Some(&at) = self.texts.get(text) {
            self.uint(at + 1);
            return;
        }
        self.out.push(0);
        self.uint(text.len() as u64);
        self.out.extend_from_slice(text.as_bytes());
        if text.len() <= SHARED_TEXT {
            self.texts.insert(text, self.count);
        }
        self.count += 1;
    }

    fn floats(&mut self, xs: &[f32]) {
        self.floats.extend_from_slice(xs);
    }

    /// Ids go as how far they are from the operation's own.
    fn id(&mut self, id: Option<u64>) {
        self.uint(id.map_or(0, |id| zigzag(id.wrapping_sub(self.host) as i64).wrapping_add(1)));
    }

    fn host(&mut self, host: u64) {
        self.int(host.wrapping_sub(self.host) as i64);
        self.host = host;
    }

    fn op(&mut self, op: &'a InOp) {
        let mut flags = 0;
        for (has, flag) in [
            (!op.props.is_empty(), PROPS),
            (!op.attributes.is_empty(), ATTRIBUTES),
            (!op.extras.is_empty(), EXTRAS),
            (op.tags.is_some(), TAGS),
            (op.voxels.is_some(), VOXELS),
            (op.voxel_patch.is_some(), PATCH),
        ] {
            if has {
                flags |= flag;
            }
        }
        match &op.kind {
            Kind::Create { host, class, name, parent } => {
                self.out.extend_from_slice(&[0, flags]);
                self.host(*host);
                self.text(class.file_name());
                self.text(name);
                self.id(*parent);
            }
            Kind::Update { host, name, parent } => {
                if name.is_some() {
                    flags |= NAME;
                }
                if parent.is_some() {
                    flags |= PARENT;
                }
                self.out.extend_from_slice(&[1, flags]);
                self.host(*host);
                if let Some(name) = name {
                    self.text(name);
                }
                if let Some(parent) = parent {
                    self.id(*parent);
                }
            }
            Kind::Delete(host) => {
                self.out.extend_from_slice(&[2, flags]);
                self.host(*host);
            }
            Kind::Broken => return,
        }
        if !op.props.is_empty() {
            self.uint(op.props.len() as u64);
            for (property, field) in &op.props {
                self.text(property.file_name());
                match field {
                    Field::Link(None) => self.out.push(NO_LINK),
                    Field::Link(Some(to)) => {
                        self.out.push(LINK);
                        self.id(Some(*to));
                    }
                    Field::Value(value) => self.value(Some(value)),
                }
            }
        }
        for map in [&op.attributes, &op.extras] {
            if !map.is_empty() {
                self.uint(map.len() as u64);
                for (name, value) in map {
                    self.text(name);
                    self.value(value.as_ref());
                }
            }
        }
        if let Some(tags) = &op.tags {
            self.uint(tags.len() as u64);
            for tag in tags {
                self.text(tag);
            }
        }
        for text in [&op.voxels, &op.voxel_patch].into_iter().flatten() {
            self.text(text);
        }
    }

    fn value(&mut self, value: Option<&'a PropertyValue>) {
        let Some(value) = value else {
            self.out.push(NONE);
            return;
        };
        match value {
            PropertyValue::Bool(false) => self.out.push(FALSE),
            PropertyValue::Bool(true) => self.out.push(TRUE),
            PropertyValue::Number(n) => {
                let n = *n;
                if n.fract() == 0.0 && n.abs() < 9.0e15 && !(n == 0.0 && n.is_sign_negative()) {
                    self.out.push(WHOLE);
                    self.int(n as i64);
                } else if f64::from(n as f32).to_bits() == n.to_bits() {
                    self.out.push(F32);
                    self.floats.push(n as f32);
                } else {
                    self.out.push(F64);
                    self.out.extend_from_slice(&n.to_le_bytes());
                }
            }
            PropertyValue::String(text) => {
                self.out.push(TEXT);
                self.text(text);
            }
            PropertyValue::Vec3(v) => {
                if let (Some(x), Some(y), Some(z)) = (eighths(v.x), eighths(v.y), eighths(v.z)) {
                    self.out.push(VEC3_EIGHTHS);
                    for n in [x, y, z] {
                        self.int(n);
                    }
                } else {
                    self.out.push(VEC3);
                    self.floats(&[v.x, v.y, v.z]);
                }
            }
            PropertyValue::Color3(c) => {
                let byte = |x: f32| {
                    let b = (x * 255.0).round();
                    ((0.0..=255.0).contains(&b) && (b / 255.0).to_bits() == x.to_bits()).then_some(b as u8)
                };
                if let (Some(r), Some(g), Some(b)) = (byte(c.r), byte(c.g), byte(c.b)) {
                    self.out.extend_from_slice(&[BYTE_COLOR, r, g, b]);
                } else {
                    self.out.push(COLOR);
                    self.floats(&[c.r, c.g, c.b]);
                }
            }
            PropertyValue::Enum(e) => {
                self.out.push(ENUM);
                self.text(e.kind().kind_name());
                self.text(e.file_name());
            }
            PropertyValue::Ref(None) => self.out.push(NO_REF),
            PropertyValue::Ref(Some(id)) => {
                self.out.push(REF);
                self.uint(id.to_bits());
            }
            PropertyValue::Vec2(v) => {
                self.out.push(VEC2);
                self.floats(&[v.x, v.y]);
            }
            PropertyValue::UDim2(u) => {
                self.out.push(UDIM2);
                self.floats(&[u.x_scale, u.x_offset, u.y_scale, u.y_offset]);
            }
            PropertyValue::UDim(u) => {
                self.out.push(UDIM);
                self.floats(&[u.scale, u.offset]);
            }
        }
    }
}

/// Operations [`write`] wrote; `None` if they don't read.
pub(crate) fn read_bytes(bytes: &[u8]) -> Option<Rep> {
    let mut r = Reader {
        rest: bytes.strip_prefix(&[MARK])?,
        host: 0,
        floats: Vec::new(),
        next_float: 0,
        texts: Vec::new(),
        known: Vec::new(),
    };
    let floats = usize::try_from(r.uint()?).ok()?;
    let at = r.rest.len().checked_sub(floats.checked_mul(4)?)?;
    let (body, planes) = r.rest.split_at(at);
    r.rest = body;
    r.floats = (0..floats)
        .map(|i| f32::from_le_bytes([planes[4 * i], planes[4 * i + 1], planes[4 * i + 2], planes[4 * i + 3]]))
        .collect();
    let count = r.uint()?;
    let mut ops = Vec::with_capacity(usize::try_from(count).ok()?.min(r.rest.len() / 3));
    for _ in 0..count {
        ops.push(r.op()?);
    }
    (r.rest.is_empty() && r.next_float == floats).then_some(Rep { ops })
}

/// What a string in the table names, worked out once.
#[derive(Clone, Copy)]
enum Known {
    Unknown,
    Class(Option<ClassKind>),
    Property(Option<Property>),
    Enum(EnumValue),
}

struct Reader<'a> {
    rest: &'a [u8],
    host: u64,
    floats: Vec<f32>,
    next_float: usize,
    texts: Vec<&'a str>,
    known: Vec<Known>,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.rest.split_at_checked(n)?;
        self.rest = rest;
        Some(head)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn uint(&mut self) -> Option<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            n |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(n);
            }
        }
        None
    }

    fn int(&mut self) -> Option<i64> {
        Some(unzigzag(self.uint()?))
    }

    fn f32(&mut self) -> Option<f32> {
        let x = *self.floats.get(self.next_float)?;
        self.next_float += 1;
        Some(x)
    }

    fn floats<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut xs = [0.0; N];
        for x in &mut xs {
            *x = self.f32()?;
        }
        Some(xs)
    }

    fn text_at(&mut self) -> Option<usize> {
        let at = self.uint()?;
        if at > 0 {
            let at = usize::try_from(at - 1).ok()?;
            return (at < self.texts.len()).then_some(at);
        }
        let len = usize::try_from(self.uint()?).ok()?;
        let text = std::str::from_utf8(self.take(len)?).ok()?;
        self.texts.push(text);
        self.known.push(Known::Unknown);
        Some(self.texts.len() - 1)
    }

    fn text(&mut self) -> Option<&'a str> {
        let at = self.text_at()?;
        Some(self.texts[at])
    }

    fn class(&mut self) -> Option<Option<ClassKind>> {
        let at = self.text_at()?;
        if let Known::Class(class) = self.known[at] {
            return Some(class);
        }
        let class = ClassKind::from_file_name(self.texts[at]);
        self.known[at] = Known::Class(class);
        Some(class)
    }

    fn property(&mut self) -> Option<Option<Property>> {
        let at = self.text_at()?;
        if let Known::Property(property) = self.known[at] {
            return Some(property);
        }
        let property = Property::from_file_name(self.texts[at]);
        self.known[at] = Known::Property(property);
        Some(property)
    }

    fn id(&mut self) -> Option<Option<u64>> {
        Some(self.uint()?.checked_sub(1).map(|n| self.host.wrapping_add(unzigzag(n) as u64)))
    }

    fn count(&mut self) -> Option<usize> {
        let n = usize::try_from(self.uint()?).ok()?;
        (n <= self.rest.len()).then_some(n)
    }

    fn op(&mut self) -> Option<InOp> {
        let kind = self.byte()?;
        let flags = self.byte()?;
        let host = self.host.wrapping_add(self.int()? as u64);
        self.host = host;
        let kind = match kind {
            0 => {
                let class = self.class()?;
                let name = self.text()?.to_owned();
                let parent = self.id()?;
                match class {
                    Some(class) => Kind::Create { host, class, name, parent },
                    None => Kind::Update { host, name: Some(name), parent: Some(parent) },
                }
            }
            1 => {
                let name = if flags & NAME != 0 { Some(self.text()?.to_owned()) } else { None };
                let parent = if flags & PARENT != 0 { Some(self.id()?) } else { None };
                Kind::Update { host, name, parent }
            }
            2 => Kind::Delete(host),
            _ => return None,
        };
        let mut op = InOp {
            kind,
            props: Vec::new(),
            attributes: Vec::new(),
            extras: Vec::new(),
            tags: None,
            voxels: None,
            voxel_patch: None,
        };
        if flags & PROPS != 0 {
            let n = self.count()?;
            op.props.reserve(n);
            for _ in 0..n {
                let property = self.property()?;
                let field = self.field(property)?;
                if let (Some(property), Some(field)) = (property, field) {
                    op.props.push((property, field));
                }
            }
        }
        for (flag, map) in [(ATTRIBUTES, &mut op.attributes), (EXTRAS, &mut op.extras)] {
            if flags & flag != 0 {
                let n = self.count()?;
                map.reserve(n);
                for _ in 0..n {
                    let name = self.text()?.to_owned();
                    map.push((name, self.value()?));
                }
            }
        }
        if flags & TAGS != 0 {
            let n = self.count()?;
            let mut tags = Vec::with_capacity(n);
            for _ in 0..n {
                tags.push(self.text()?.to_owned());
            }
            op.tags = Some(tags);
        }
        if flags & VOXELS != 0 {
            op.voxels = Some(self.text()?.to_owned());
        }
        if flags & PATCH != 0 {
            op.voxel_patch = Some(self.text()?.to_owned());
        }
        Some(op)
    }

    /// A property's value: `Some(None)` for one that reads but doesn't fit it.
    fn field(&mut self, property: Option<Property>) -> Option<Option<Field>> {
        let is_ref = property.is_some_and(|p| p.expected_kind() == "ref");
        match *self.rest.first()? {
            NO_LINK => {
                self.take(1)?;
                return Some(is_ref.then_some(Field::Link(None)));
            }
            LINK => {
                self.take(1)?;
                let to = self.id()??;
                return Some(is_ref.then_some(Field::Link(Some(to))));
            }
            _ => {}
        }
        let value = self.value()?;
        let fits = |p: Property, v: &PropertyValue| match (p.enum_kind(), v) {
            (Some(kind), PropertyValue::Enum(e)) => e.kind() == kind,
            (Some(_), _) | (None, PropertyValue::Enum(_)) => false,
            (None, v) => p.expected_kind() == v.kind_name(),
        };
        Some(match (property, value) {
            (Some(p), Some(v)) if !is_ref && fits(p, &v) => Some(Field::Value(v)),
            _ => None,
        })
    }

    /// A value: `Some(None)` for none, or an enumeration's this copy doesn't know.
    fn value(&mut self) -> Option<Option<PropertyValue>> {
        Some(Some(match self.byte()? {
            NONE => return Some(None),
            FALSE => PropertyValue::Bool(false),
            TRUE => PropertyValue::Bool(true),
            F64 => PropertyValue::Number(f64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            F32 => PropertyValue::Number(f64::from(self.f32()?)),
            WHOLE => PropertyValue::Number(self.int()? as f64),
            VEC3_EIGHTHS => {
                let mut xyz = [0.0; 3];
                for x in &mut xyz {
                    *x = self.int()? as f32 / 8.0;
                }
                PropertyValue::Vec3(Vec3::new(xyz[0], xyz[1], xyz[2]))
            }
            TEXT => PropertyValue::String(self.text()?.to_owned()),
            VEC3 => {
                let [x, y, z] = self.floats()?;
                PropertyValue::Vec3(Vec3::new(x, y, z))
            }
            BYTE_COLOR => {
                let [r, g, b]: [u8; 3] = self.take(3)?.try_into().ok()?;
                let c = |x: u8| f32::from(x) / 255.0;
                PropertyValue::Color3(Color3::new(c(r), c(g), c(b)))
            }
            COLOR => {
                let [r, g, b] = self.floats()?;
                PropertyValue::Color3(Color3::new(r, g, b))
            }
            ENUM => {
                let kind = self.text()?;
                let at = self.text_at()?;
                if let Known::Enum(e) = self.known[at]
                    && e.kind().kind_name() == kind
                {
                    PropertyValue::Enum(e)
                } else {
                    let Some(e) = EnumKind::ALL
                        .iter()
                        .find(|k| k.kind_name() == kind)
                        .and_then(|k| k.from_file_name(self.texts[at]))
                    else {
                        return Some(None);
                    };
                    self.known[at] = Known::Enum(e);
                    PropertyValue::Enum(e)
                }
            }
            NO_REF => PropertyValue::Ref(None),
            REF => PropertyValue::Ref(Some(playlibre_instance::InstanceId::from_bits(self.uint()?))),
            VEC2 => {
                let [x, y] = self.floats()?;
                PropertyValue::Vec2(Vec2::new(x, y))
            }
            UDIM2 => {
                let [a, b, c, d] = self.floats()?;
                PropertyValue::UDim2(UDim2::new(a, b, c, d))
            }
            UDIM => {
                let [a, b] = self.floats()?;
                PropertyValue::UDim(UDim::new(a, b))
            }
            _ => return None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::{InstanceId, Material};

    fn op(kind: Kind) -> InOp {
        InOp {
            kind,
            props: Vec::new(),
            attributes: Vec::new(),
            extras: Vec::new(),
            tags: None,
            voxels: None,
            voxel_patch: None,
        }
    }

    fn sample() -> Vec<InOp> {
        let mut part =
            op(Kind::Create { host: 40, class: ClassKind::Part, name: "Rod".into(), parent: Some(39) });
        part.props = vec![
            (Property::Position, Field::Value(PropertyValue::Vec3(Vec3::new(24.0, -0.125, 1.0e9)))),
            (Property::Orientation, Field::Value(PropertyValue::Vec3(Vec3::new(0.1, f32::INFINITY, -0.0)))),
            (Property::Color, Field::Value(PropertyValue::Color3(Color3::new(163.0 / 255.0, 0.0, 1.0)))),
            (Property::BackgroundColor, Field::Value(PropertyValue::Color3(Color3::new(0.3, 0.2, 2.0)))),
            (Property::Material, Field::Value(PropertyValue::Enum(EnumValue::Material(Material::Metal)))),
            (Property::Transparency, Field::Value(PropertyValue::Number(0.550000011920929))),
            (Property::Reflectance, Field::Value(PropertyValue::Number(0.1))),
            (Property::Anchored, Field::Value(PropertyValue::Bool(true))),
            (Property::CanCollide, Field::Value(PropertyValue::Bool(false))),
            (Property::Text, Field::Value(PropertyValue::String("ü".repeat(100)))),
            (Property::GuiSize, Field::Value(PropertyValue::UDim2(UDim2::new(0.5, 10.0, 1.0, -3.0)))),
            (Property::Part0, Field::Link(Some(7))),
            (Property::Part1, Field::Link(None)),
        ];
        part.attributes = vec![
            ("Heat".into(), Some(PropertyValue::Number(-3.0))),
            ("Big".into(), Some(PropertyValue::Number(f64::MAX))),
            ("Gone".into(), None),
            ("Where".into(), Some(PropertyValue::Vec2(Vec2::new(1.5, 2.0)))),
            ("Pad".into(), Some(PropertyValue::UDim(UDim::new(0.25, 4.0)))),
        ];
        part.extras = vec![("AudioCanCollide".into(), Some(PropertyValue::Bool(false)))];
        part.tags = Some(vec!["Hot".into(), "Rod".into()]);
        let mut terrain = op(Kind::Update { host: 3, name: None, parent: None });
        terrain.voxels = Some("cells".into());
        terrain.voxel_patch = Some("patch".into());
        let far = InstanceId::from_bits(u64::MAX - 5).to_bits();
        vec![
            part.clone(),
            op(Kind::Create { host: far, class: ClassKind::Folder, name: "Rod".into(), parent: None }),
            op(Kind::Update { host: 40, name: Some("Rod2".into()), parent: Some(None) }),
            op(Kind::Update { host: 41, name: None, parent: Some(Some(far)) }),
            terrain,
            op(Kind::Delete(2)),
            part,
        ]
    }

    #[test]
    fn operations_read_back_as_they_were_written() {
        let ops = sample();
        let back = read_bytes(&write(&ops)).unwrap().ops;
        assert_eq!(back.len(), ops.len());
        for (a, b) in ops.iter().zip(&back) {
            assert_eq!(format!("{a:?}"), format!("{b:?}"));
        }
        let PropertyValue::Vec3(turn) = back[0].props[1].1.clone().value() else { panic!() };
        assert!(turn.z.is_sign_negative());
    }

    #[test]
    fn broken_operations_are_left_out() {
        let ops = vec![op(Kind::Broken), op(Kind::Delete(9))];
        assert_eq!(read_bytes(&write(&ops)).unwrap().ops, vec![op(Kind::Delete(9))]);
    }

    #[test]
    fn values_of_the_wrong_kind_are_dropped() {
        let mut wrong = op(Kind::Update { host: 1, name: None, parent: None });
        wrong.props = vec![
            (Property::Anchored, Field::Value(PropertyValue::Number(1.0))),
            (Property::Material, Field::Value(PropertyValue::String("metal".into()))),
            (Property::Part0, Field::Value(PropertyValue::Bool(true))),
            (Property::Position, Field::Link(Some(3))),
        ];
        assert!(read_bytes(&write(&[wrong])).unwrap().ops[0].props.is_empty());
    }

    #[test]
    fn nothing_sent_can_crash_the_reader() {
        let good = write(&sample());
        for cut in 0..good.len() {
            assert!(read_bytes(&good[..cut]).is_none());
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut bad = good.clone();
            let at = (seed % bad.len() as u64) as usize;
            bad[at] = (seed >> 32) as u8;
            let _ = read_bytes(&bad);
        }
        let mut huge = vec![MARK];
        huge.extend_from_slice(&[0xff; 9]);
        huge.push(1);
        assert!(read_bytes(&huge).is_none());
    }

    impl Field {
        fn value(self) -> PropertyValue {
            match self {
                Field::Value(v) => v,
                Field::Link(_) => panic!("a link"),
            }
        }
    }
}
