//! A host's world updates read straight into operations, with no JSON
//! values built on the way.

use std::fmt;

use playlibre_instance::serde_json::{self, Value as Json};
use playlibre_instance::{ClassKind, Color3, Property, PropertyValue, UDim, UDim2, Vec2, Vec3, place};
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
