//! Opens place and model files saved by the reference editor (binary `.rbxl` and
//! `.rbxm`, XML `.rbxlx` and `.rbxmx`) as PlayLibre instance trees.
//!
//! The files are read with the open-source rbx-dom crates. Each instance
//! becomes the PlayLibre class of the same name where there is one, a
//! close stand-in where there isn't (a mesh part becomes a part, a wedge
//! part a wedge-shaped part), and a folder otherwise, so nothing under it
//! is lost. Properties are matched by name and converted; whatever can't
//! be is counted in the [`Report`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use playlibre_instance::{
    ClassKind, Color3, EnumValue, InstanceId, InstanceTree, PartShape, Property, PropertyValue, Rotation,
    UDim, UDim2, Vec2, Vec3,
};
use playlibre_script::names;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, WeakDom};

mod collision;
use playlibre_instance::csg;
pub mod meshes;
mod migrations;
pub mod terrain;
mod unions;

/// Why a file couldn't be opened.
#[derive(Debug)]
pub enum ImportError {
    Read(std::io::Error),
    /// Neither a binary nor an XML file of this kind.
    NotAPlaceFile,
    Binary(String),
    Xml(String),
    /// Instances inside one another deeper than [`MAX_DEPTH`].
    TooDeep,
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::Read(e) => write!(f, "could not read the file: {e}"),
            ImportError::NotAPlaceFile => write!(f, "this isn't a place or model file"),
            ImportError::Binary(e) => write!(f, "could not read the binary file: {e}"),
            ImportError::Xml(e) => write!(f, "could not read the XML file: {e}"),
            ImportError::TooDeep => {
                write!(f, "its instances are nested more than {MAX_DEPTH} deep, more than any game uses")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// What an import brought across, and what it had to leave behind.
#[derive(Debug, Default, Clone)]
pub struct Report {
    /// Instances made in the tree.
    pub instances: usize,
    /// Properties set.
    pub properties: usize,
    /// Scripts brought across (scripts, local scripts and module scripts).
    pub scripts: usize,
    /// Classes made as a close stand-in, by the file's class name.
    pub stand_ins: BTreeMap<String, usize>,
    /// Classes PlayLibre doesn't have, made as folders, by class name.
    pub unknown_classes: BTreeMap<String, usize>,
    /// Properties that weren't brought across, as `Class.Property`.
    pub skipped_properties: BTreeMap<String, usize>,
    /// Values only Studio uses (scripts can't read them and PlayLibre has
    /// no setting for them), left out without a mention.
    pub studio_only: usize,
    /// Services PlayLibre doesn't have, left out with everything in them.
    pub skipped_services: Vec<String>,
    /// Animations whose keyframes were saved beside the file.
    pub animations: usize,
    /// One-stud terrain cells filled from the file's terrain.
    pub terrain_cells: usize,
    /// Model files made from shapes stored inside the file (unions), by
    /// file name, for the caller to save where models are looked for.
    pub files: Vec<(String, Vec<u8>)>,
    /// Unions drawn roughly (from their collision pieces, or as a block)
    /// because the file keeps their real shape online and no saved copy
    /// was found beside it (see [`online_union_shapes`]).
    pub online_unions: usize,
    /// Anything else worth telling the creator.
    pub notes: Vec<String>,
}

impl Report {
    /// A few lines saying what came across and what didn't.
    pub fn summary(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "Brought across {} instances ({} scripts) and {} property values.",
            self.instances, self.scripts, self.properties
        )];
        let list = |map: &BTreeMap<String, usize>, n: usize| {
            let mut v: Vec<(&String, &usize)> = map.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            v.iter().take(n).map(|(k, c)| format!("{k} ×{c}")).collect::<Vec<_>>().join(", ")
        };
        if self.animations > 0 {
            lines.push(format!("Animations saved beside the file: {}.", self.animations));
        }
        if self.terrain_cells > 0 {
            lines.push(format!("Terrain: {} cells.", self.terrain_cells));
        }
        if self.online_unions > 0 {
            lines.push(format!(
                "{} unions keep their real shape online, so they are drawn roughly. Run \
                 `playlibre shapes <this file>` to save their shapes beside it, then open it again.",
                self.online_unions
            ));
        }
        lines.extend(self.notes.iter().cloned());
        if !self.stand_ins.is_empty() {
            lines.push(format!("Made as the closest PlayLibre class: {}.", list(&self.stand_ins, 12)));
        }
        if !self.unknown_classes.is_empty() {
            lines
                .push(format!("Not in PlayLibre yet, kept as folders: {}.", list(&self.unknown_classes, 12)));
        }
        if !self.skipped_services.is_empty() {
            lines.push(format!("Services left out: {}.", self.skipped_services.join(", ")));
        }
        if !self.skipped_properties.is_empty() {
            lines.push(format!(
                "{} kinds of property weren't brought across, most often {}.",
                self.skipped_properties.len(),
                list(&self.skipped_properties, 8)
            ));
        }
        lines
    }

    fn skip(&mut self, class: &str, property: &str) {
        *self.skipped_properties.entry(format!("{class}.{property}")).or_default() += 1;
    }
}

/// Reads a place file of either kind from its bytes.
pub fn read_dom(bytes: &[u8]) -> Result<WeakDom, ImportError> {
    read_dom_noting(bytes, &mut Vec::new())
}

/// Reads a place or model file, noting in `notes` anything it had to leave out to
/// read it at all.
pub fn read_dom_noting(bytes: &[u8], notes: &mut Vec<String>) -> Result<WeakDom, ImportError> {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(0);
    let body = &bytes[start..];
    let body = body.strip_prefix(b"\xEF\xBB\xBF".as_slice()).unwrap_or(body);
    let dom = if body.starts_with(b"<roblox!") {
        read_binary(body, notes)?
    } else if body.starts_with(b"<roblox") || body.starts_with(b"<?xml") {
        // The XML reader calls itself for each level, so a file nested
        // deeper than any game would use up the stack and close the app.
        if xml_depth(body) > MAX_DEPTH {
            return Err(ImportError::TooDeep);
        }
        let mut dom = rbx_xml::from_reader_default(body).map_err(|e| ImportError::Xml(e.to_string()))?;
        if let Some(map) = xml_content_map(body) {
            let terrain = dom.descendants().find(|i| i.class == "Terrain").map(|i| i.referent());
            if let Some(t) = terrain.and_then(|t| dom.get_by_ref_mut(t)) {
                t.properties.insert("VoxelGridAssetContentMap".into(), Variant::BinaryString(map.into()));
            }
        }
        dom
    } else {
        return Err(ImportError::NotAPlaceFile);
    };
    // Bringing instances across goes a level deeper for each level too.
    if dom_depth(&dom) > MAX_DEPTH {
        return Err(ImportError::TooDeep);
    }
    Ok(dom)
}

/// An XML file's expanded terrain, in the binary file's layout.
fn xml_content_map(body: &[u8]) -> Option<Vec<u8>> {
    const OPEN: &[u8] = b"<AssetContentMap name=\"VoxelGridAssetContentMap\">";
    let start = body.windows(OPEN.len()).position(|w| w == OPEN)? + OPEN.len();
    let len = body[start..].iter().position(|b| *b == b'<')?;
    let text = std::str::from_utf8(&body[start..start + len]).ok()?;
    let text = text.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    let entries: Vec<serde_json::Value> = serde_json::from_str(&text).ok()?;
    let mut out = vec![2];
    let mut count = 0u64;
    let mut body = Vec::new();
    for e in &entries {
        let (Some(key), Some(data)) = (e["key"].as_str(), e["data"].as_str()) else { continue };
        let data = base64(data)?;
        for part in [key.as_bytes(), &data] {
            body.extend((part.len() as u32).to_le_bytes());
            body.extend(part);
        }
        count += 1;
    }
    out.extend(count.to_le_bytes());
    out.extend(body);
    Some(out)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut n) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    Some(out)
}

/// How deep instances may be inside one another in a file. Real games stay
/// within a few dozen levels.
pub const MAX_DEPTH: usize = 1000;

/// How deeply `<Item>` elements nest in an XML file, read without parsing it.
fn xml_depth(xml: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let mut at = 0;
    while let Some(offset) = xml[at..].iter().position(|b| *b == b'<') {
        at += offset + 1;
        let rest = &xml[at..];
        if rest.starts_with(b"Item") && rest.get(4).is_some_and(|b| b.is_ascii_whitespace() || *b == b'>') {
            depth += 1;
            deepest = deepest.max(depth);
        } else if rest.starts_with(b"/Item>") || rest.starts_with(b"/Item ") {
            depth = depth.saturating_sub(1);
        }
    }
    deepest
}

/// How deeply instances nest in `dom`, walked without calling itself.
fn dom_depth(dom: &WeakDom) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(dom.root_ref(), 0usize)];
    while let Some((at, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        if deepest > MAX_DEPTH {
            break;
        }
        if let Some(inst) = dom.get_by_ref(at) {
            stack.extend(inst.children().iter().map(|c| (*c, depth + 1)));
        }
    }
    deepest
}

/// Reads a binary file. A newer Studio sometimes saves a property in a
/// different form than the class list here expects (the property changed its
/// type); rather than give up on the whole file, that property is read
/// as whatever the file says it is, and the file read again.
fn read_binary(body: &[u8], notes: &mut Vec<String>) -> Result<WeakDom, ImportError> {
    let bundled = rbx_reflection_database::get_bundled();
    let first = match rbx_binary::Deserializer::new().skip_properties(unused).deserialize(body) {
        Ok(dom) => return Ok(dom),
        Err(e) => e.to_string(),
    };
    let mut db = None::<rbx_reflection::ReflectionDatabase<'static>>;
    let mut error = first;
    for _ in 0..32 {
        let Some((class, property)) = mistyped_property(&error) else { break };
        let db = db.get_or_insert_with(|| bundled.clone());
        if !forget_property(db, &class, &property) {
            break;
        }
        notes.push(format!(
            "{class}.{property} was saved in a newer form than PlayLibre knows, so it was read as the file has it."
        ));
        match rbx_binary::Deserializer::new()
            .reflection_database(db)
            .skip_properties(unused)
            .deserialize(body)
        {
            Ok(dom) => return Ok(dom),
            Err(e) => error = e.to_string(),
        }
    }
    Err(ImportError::Binary(error))
}

/// The class and property a binary reading error is about, when it's one
/// of a value not in the form the class list expects.
fn mistyped_property(error: &str) -> Option<(String, String)> {
    let rest = [
        "Type mismatch: Property ",
        "Invalid property data: Property ",
        "Invalid property data: CFrame property ",
    ]
    .iter()
    .find_map(|p| error.find(p).map(|at| &error[at + p.len()..]))?;
    let full = rest.split([' ', ',']).next()?;
    let (class, property) = full.split_once('.')?;
    Some((class.to_owned(), property.to_owned()))
}

/// Takes `property` (by its name or the name it's saved under) out of
/// `class` and the classes it comes from, so it's read as the file has it.
fn forget_property(
    db: &mut rbx_reflection::ReflectionDatabase<'static>,
    class: &str,
    property: &str,
) -> bool {
    let mut removed = false;
    let mut current = Some(class.to_owned());
    while let Some(name) = current {
        let Some(c) = db.classes.get_mut(name.as_str()) else { break };
        let before = c.properties.len();
        c.properties.retain(|n, p| {
            let saved_as = match &p.kind {
                rbx_reflection::PropertyKind::Canonical {
                    serialization: rbx_reflection::PropertySerialization::SerializesAs(s),
                } => Some(*s),
                _ => None,
            };
            *n != property && saved_as != Some(property)
        });
        removed |= c.properties.len() != before;
        current = c.superclass.map(str::to_owned);
    }
    removed
}

/// Where union shapes rebuilt from their parts are kept between runs, so
/// opening a big game again doesn't work them out again (none: not kept).
pub fn set_union_cache(dir: Option<std::path::PathBuf>) {
    unions::set_shape_cache(dir);
}

/// Whether a file name looks like one this crate opens.
pub fn is_place_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "rbxl" | "rbxlx" | "rbxm" | "rbxmx"))
}

/// Opens a place (or a model, which lands in the workspace) as a new tree.
pub fn open(path: &Path) -> Result<(InstanceTree, Report), ImportError> {
    let bytes = std::fs::read(path).map_err(ImportError::Read)?;
    let mut notes = Vec::new();
    let dom = read_dom_noting(&bytes, &mut notes)?;
    let mut tree = InstanceTree::new();
    let mut importer = Importer::new(&dom);
    importer.assets = assets_dir(path);
    importer.report.notes = notes;
    let report = importer.place(&mut tree);
    tree.drain_changes();
    tree.trim();
    // Freeing the file's copy of a big game takes a tenth of a second; no
    // one waits on it (with no thread to be had, it's freed here).
    #[cfg(not(target_arch = "wasm32"))]
    let _ = std::thread::Builder::new().name("free place file".into()).spawn(move || drop(dom));
    Ok((tree, report))
}

/// The folder files for asset numbers are looked for in, beside `place`.
pub fn assets_dir(place: &Path) -> Option<std::path::PathBuf> {
    place.parent().map(|p| p.join("assets"))
}

/// The asset numbers of the union shapes the file at `place` keeps only
/// online and that aren't saved in its [`assets_dir`] yet. Saving them
/// there (as `<number>`, the asset's bytes as served) gives the unions
/// their real shapes the next time the file is opened.
pub fn online_union_shapes(place: &Path) -> Result<Vec<String>, ImportError> {
    let bytes = std::fs::read(place).map_err(ImportError::Read)?;
    let dom = read_dom(&bytes)?;
    let dir = assets_dir(place);
    let find = move |id: &str| unions::read_saved(dir.as_deref()?, id);
    Ok(unions::online_shapes(&dom, &find))
}

/// Whether `bytes` are a union's asset that [`online_union_shapes`] asks for.
pub fn is_union_asset(bytes: &[u8]) -> bool {
    unions::read_asset(bytes).is_some()
}

/// Puts a place's services' contents into `tree`'s services (or, for a
/// model file, its instances into the workspace).
pub fn import_place(tree: &mut InstanceTree, dom: &WeakDom) -> Report {
    Importer::new(dom).place(tree)
}

impl Importer<'_> {
    fn place(mut self, tree: &mut InstanceTree) -> Report {
        let importer = &mut self;
        let dom = importer.dom;
        let root = dom.root();
        let is_place =
            root.children().iter().filter_map(|r| dom.get_by_ref(*r)).any(|i| i.class == "Workspace");
        if is_place {
            for &child in root.children() {
                let Some(inst) = dom.get_by_ref(child) else { continue };
                let class = names::service_alias(inst.class.as_str());
                match names::class_from_name(class).and_then(|c| tree.service(c)) {
                    Some(service) => {
                        if inst.class == "Workspace"
                            && !inst.properties.contains_key(&"FallenPartsDestroyHeight".into())
                        {
                            let _ = tree.set(
                                service,
                                Property::FallenPartsDestroyHeight,
                                PropertyValue::Number(-500.0),
                            );
                        }
                        importer.properties(tree, inst, service);
                        let before = tree.children(service).map(<[InstanceId]>::len).unwrap_or(0);
                        importer.children(tree, inst, service);
                        if inst.class == "ReplicatedFirst" {
                            let made =
                                tree.children(service).map(|c| c[before..].to_vec()).unwrap_or_default();
                            for id in made {
                                let _ = tree.set_extra(
                                    id,
                                    playlibre_instance::REPLICATED_FIRST,
                                    Some(PropertyValue::Bool(true)),
                                );
                            }
                        }
                    }
                    // The place allows web requests: the same game setting here.
                    None if inst.class == "HttpService" => {
                        if let Some(Variant::Bool(true)) = inst.properties.get(&"HttpEnabled".into()) {
                            let _ = tree.set_extra(
                                tree.workspace(),
                                playlibre_script::web::HTTP_ENABLED,
                                Some(PropertyValue::Bool(true)),
                            );
                        }
                    }
                    // Something that isn't a service, left at the top: it goes in the workspace.
                    None if !importer.is_service(inst.class.as_str()) => {
                        let ws = tree.workspace();
                        importer.instance(tree, inst, ws);
                    }
                    // Studio's own bookkeeping.
                    None if inst.class == "Instance" => {}
                    // A service PlayLibre doesn't have: only worth a mention if it held anything.
                    None if !inst.children().is_empty() => {
                        importer.report.skipped_services.push(inst.class.to_string())
                    }
                    None => {}
                }
            }
        } else {
            let ws = tree.workspace();
            importer.children(tree, root, ws);
        }
        importer.finish(tree);
        self.report
    }
}

/// Puts a model file's instances under `parent`, returning them and the report.
pub fn import_model(tree: &mut InstanceTree, dom: &WeakDom, parent: InstanceId) -> (Vec<InstanceId>, Report) {
    let mut importer = Importer::new(dom);
    let made = importer.children(tree, dom.root(), parent);
    importer.finish(tree);
    (made, importer.report)
}

struct Importer<'a> {
    dom: &'a WeakDom,
    db: &'static rbx_reflection::ReflectionDatabase<'static>,
    report: Report,
    /// The file's instances to the ones made for them.
    made: HashMap<Ref, InstanceId, foldhash::fast::RandomState>,
    /// Links to set once everything is made.
    links: Vec<(InstanceId, Property, Ref)>,
    /// Links PlayLibre has no setting for, kept by name for scripts.
    kept_links: Vec<(InstanceId, String, Ref)>,
    /// The place's collision groups.
    groups: Vec<collision::Group>,
    /// Animation asset numbers already looked for beside the file.
    animations_read: std::collections::HashSet<String>,
    /// Where files for asset numbers are kept, beside the opened file.
    assets: Option<std::path::PathBuf>,
    /// Union shapes rebuilt from the parts they were made of, worked out
    /// for the whole file at once when the first union is met (see
    /// [`unions::Rebuilt`]), once [`Importer::assets`] is known.
    rebuilt: Option<unions::Rebuilt>,
    /// Drawn union shapes kept in the file, as text (see [`unions::Drawn`]).
    drawn: Option<unions::Drawn>,
    /// The fullest copy of each union shape (see [`unions::Copies`]).
    copies: Option<unions::Copies>,
    file_names: HashSet<String>,
    asset_files: Option<HashSet<String>>,
    union_names: HashMap<[usize; 4], String, foldhash::fast::RandomState>,
}

impl<'a> Importer<'a> {
    fn new(dom: &'a WeakDom) -> Self {
        Self {
            dom,
            db: rbx_reflection_database::get_bundled(),
            report: Report::default(),
            made: HashMap::with_capacity_and_hasher(dom.descendants().size_hint().0, Default::default()),
            links: Vec::new(),
            kept_links: Vec::new(),
            groups: collision::groups(dom),
            animations_read: Default::default(),
            assets: None,
            rebuilt: None,
            drawn: None,
            copies: None,
            file_names: HashSet::new(),
            asset_files: None,
            union_names: HashMap::default(),
        }
    }

    fn children(&mut self, tree: &mut InstanceTree, from: &Instance, into: InstanceId) -> Vec<InstanceId> {
        let mut made = Vec::new();
        for &child in from.children() {
            let Some(inst) = self.dom.get_by_ref(child) else { continue };
            if let Some(id) = self.instance(tree, inst, into) {
                made.push(id);
            }
        }
        made
    }

    /// Makes `inst` (and everything under it) under `parent`.
    fn instance(
        &mut self,
        tree: &mut InstanceTree,
        inst: &Instance,
        parent: InstanceId,
    ) -> Option<InstanceId> {
        let file_class = inst.class.as_str();
        let (class, shape) = self.class_for(inst);
        // The starter player's folders already exist: fill them.
        let id = match tree
            .starter_scripts(class)
            .filter(|_| tree.class(parent) == Ok(ClassKind::StarterPlayer))
        {
            Some(existing) => existing,
            None if class == ClassKind::Terrain => {
                let terrain = tree.terrain_or_make().ok()?;
                self.terrain(tree, inst, terrain);
                self.made.insert(inst.referent(), terrain);
                self.children(tree, inst, terrain);
                return Some(terrain);
            }
            None => {
                let id = tree.create(class, inst.name.as_str()).ok()?;
                if tree.set_parent(id, Some(parent)).is_err() {
                    let _ = tree.destroy(id);
                    return None;
                }
                self.report.instances += 1;
                id
            }
        };
        if matches!(class, ClassKind::Script | ClassKind::LocalScript | ClassKind::ModuleScript) {
            self.report.scripts += 1;
        }
        self.made.insert(inst.referent(), id);
        if let Some(shape) = shape
            && tree.set(id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(shape))).is_ok()
        {
            self.report.properties += 1;
        }
        if class == ClassKind::Other {
            let _ = tree.set(id, Property::OtherClass, PropertyValue::String(file_class.to_owned()));
        }
        if names::stand_in(file_class).is_some() {
            let _ = tree.set_extra(id, names::STAND_IN, Some(PropertyValue::String(file_class.to_owned())));
        }
        self.properties(tree, inst, id);
        if let Some(&Variant::Int32(n)) = inst.properties.get(&"RootPriority".into())
            && n != 0
        {
            let _ = tree.set_extra(id, "RootPriority", Some(PropertyValue::Number(n as f64)));
        }
        if tree.get_bool(id, Property::Anchored) == Some(true) {
            for (name, belt) in [("Velocity", names::BELT), ("RotVelocity", names::BELT_SPIN)] {
                if let Some(Variant::Vector3(v)) = inst.properties.get(&name.into())
                    && (v.x, v.y, v.z) != (0.0, 0.0, 0.0)
                {
                    let _ = tree.set_extra(id, belt, Some(PropertyValue::Vec3(Vec3::new(v.x, v.y, v.z))));
                }
            }
        }
        if matches!(file_class, "SpecialMesh" | "BlockMesh" | "CylinderMesh") {
            self.special_mesh(tree, inst, parent);
        }
        self.shape_from_file(tree, inst, id);
        if class == ClassKind::Animation {
            self.animation_asset(tree, id);
        }
        self.children(tree, inst, id);
        Some(id)
    }

    /// Gives a model to a part whose shape PlayLibre has no setting for:
    /// a union or mesh part shape stored in the file, or a corner wedge.
    fn shape_from_file(&mut self, tree: &mut InstanceTree, inst: &Instance, id: InstanceId) {
        let made = match inst.class.as_str() {
            "UnionOperation" | "NegateOperation" | "PartOperation" => {
                let key = unions::graphics_bytes(inst).map(|g| {
                    let p = unions::physics_bytes(inst).unwrap_or_default();
                    [g.as_ptr() as usize, g.len(), p.as_ptr() as usize, p.len()]
                });
                if let Some(name) = key.and_then(|k| self.union_names.get(&k))
                    && tree.set(id, Property::MeshId, PropertyValue::String(name.clone())).is_ok()
                {
                    self.report.properties += 1;
                    return;
                }
                let dir = self.assets.clone();
                let find = move |id: &str| unions::read_saved(dir.as_deref()?, id);
                let dom = self.dom;
                let rebuilt = self.rebuilt.get_or_insert_with(|| unions::Rebuilt::all_in(dom, &find));
                let mut physics = unions::physics_bytes(inst).map(<[u8]>::to_vec);
                // Its drawn shape, its parts, then its saved asset (a
                // published union keeps only its asset number). Each as
                // .obj text and the file name for it.
                let drawn = self.drawn.get_or_insert_with(|| unions::Drawn::all_in(dom)).get(inst);
                let key = key.filter(|_| drawn.is_some());
                let mut named = drawn.or_else(|| rebuilt.obj(inst, &find));
                let with_name = |text: String| {
                    let name = meshes::file_name("union", &text);
                    (text, name)
                };
                if named.is_none()
                    && let Some(asset) = unions::saved_asset(inst, &find)
                {
                    physics = asset.physics.clone().or(physics);
                    named = unions::from_asset(inst, &asset, &find).map(|t| with_name(t.to_obj()));
                }
                let copy = (named.is_none() || physics.as_deref().and_then(meshes::union_pieces).is_none())
                    .then(|| self.copies.get_or_insert_with(|| unions::Copies::all_in(dom)).best(dom, inst))
                    .flatten();
                if let Some(copy) = copy {
                    if named.is_none() {
                        named = self
                            .drawn
                            .as_ref()
                            .and_then(|d| d.get(copy))
                            .or_else(|| rebuilt.obj(copy, &find));
                    }
                    if physics.as_deref().and_then(meshes::union_pieces).is_none() {
                        physics = unions::physics_bytes(copy).map(<[u8]>::to_vec).or(physics);
                    }
                }
                // Last, its collision pieces: near its shape, but rough.
                let rough = named.is_none();
                let named = named.or_else(|| {
                    physics.as_deref().and_then(meshes::union_physics).map(|s| with_name(s.to_obj()))
                });
                let online = unions::online_number(inst);
                if rough && online.is_some() {
                    self.report.online_unions += 1;
                }
                match named {
                    Some((text, name)) => {
                        let file = format!("{}.collision.obj", name.trim_end_matches(".obj"));
                        if !self.file_names.contains(&file)
                            && let Some(collision) = physics.as_deref().and_then(meshes::union_collision)
                        {
                            self.add_file(file, || collision.into_bytes());
                        }
                        if let Some(key) = key {
                            self.union_names.insert(key, name.clone());
                        }
                        Some((name, text))
                    }
                    None => {
                        match online {
                            Some(number) => {
                                let url = PropertyValue::String(format!("rbxassetid://{number}"));
                                if tree.set(id, Property::MeshId, url).is_ok() {
                                    self.report.properties += 1;
                                }
                            }
                            None => self.report.skip(inst.class.as_str(), "MeshData"),
                        }
                        None
                    }
                }
            }
            "MeshPart" => {
                let missing = tree
                    .get_string(id, Property::MeshId)
                    .and_then(|m| asset_number(&m))
                    .is_some_and(|n| !self.has_asset(&n, &["", ".mesh", ".obj"]));
                let physics = unions::physics_bytes(inst).filter(|_| missing);
                match physics.and_then(meshes::union_physics) {
                    Some(shape) => {
                        let text = shape.to_obj();
                        let name = meshes::file_name("mesh", &text);
                        if let Some(collision) = physics.and_then(meshes::union_collision) {
                            let file = format!("{}.collision.obj", name.trim_end_matches(".obj"));
                            self.add_file(file, || collision.into_bytes());
                        }
                        Some((name, text))
                    }
                    None => None,
                }
            }
            "TrussPart" => {
                let size = tree.get_vec3(id, Property::Size).unwrap_or(Vec3::new(2.0, 2.0, 2.0));
                let cells = [size.x, size.y, size.z].map(|s| (s / 2.0).round().max(1.0) as u32);
                let name = format!("truss-{}x{}x{}.obj", cells[0], cells[1], cells[2]);
                if self.file_names.contains(&name) {
                    Some((name, String::new()))
                } else {
                    let (model, solid) = meshes::truss(cells);
                    let collision = format!("truss-{}x{}x{}.collision.obj", cells[0], cells[1], cells[2]);
                    self.add_file(collision, || solid.into_bytes());
                    Some((name, model))
                }
            }
            "CornerWedgePart" => {
                let _ =
                    tree.set(id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(PartShape::Block)));
                Some(("cornerwedge.obj".to_owned(), meshes::corner_wedge()))
            }
            _ => None,
        };
        let Some((name, text)) = made else { return };
        if tree.set(id, Property::MeshId, PropertyValue::String(name.clone())).is_ok() {
            self.report.properties += 1;
        }
        self.add_file(name, || text.into_bytes());
    }

    fn add_file(&mut self, name: String, bytes: impl FnOnce() -> Vec<u8>) {
        if !self.file_names.contains(&name) {
            self.file_names.insert(name.clone());
            self.report.files.push((name, bytes()));
        }
    }

    /// An animation whose keyframes were saved beside the file (as
    /// `assets/<number>.rbxm`): the sequence is brought into the server's
    /// storage and marked with its address, so the game plays it for
    /// every animation with that address.
    fn animation_asset(&mut self, tree: &mut InstanceTree, animation: InstanceId) {
        let Some(url) = tree.get_string(animation, Property::AnimationId) else { return };
        let Some(number) = asset_number(&url) else { return };
        if !self.animations_read.insert(number.clone()) {
            return;
        }
        let Some(dir) = self.assets.as_ref() else { return };
        let Some(bytes) =
            ["", ".rbxm", ".rbxmx"].iter().find_map(|e| std::fs::read(dir.join(format!("{number}{e}"))).ok())
        else {
            return;
        };
        let Ok(dom) = read_dom(&bytes) else {
            self.report.notes.push(format!("The saved animation {number} couldn't be read."));
            return;
        };
        let Some((_, made)) = keep_sequence(tree, &dom, &format!("rbxassetid://{number}")) else { return };
        self.report.instances += made;
        self.report.animations += 1;
    }

    fn has_asset(&mut self, id: &str, endings: &[&str]) -> bool {
        let Some(dir) = self.assets.as_ref() else { return false };
        let files = self.asset_files.get_or_insert_with(|| {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        });
        endings.iter().any(|e| files.contains(&format!("{id}{e}")))
    }

    /// An old-style mesh inside a part: changes the part's shape, or gives
    /// it a model file. (The mesh itself is kept too, for scripts.)
    fn special_mesh(&mut self, tree: &mut InstanceTree, inst: &Instance, part: InstanceId) {
        if tree.class(part) != Ok(ClassKind::Part) {
            return;
        }
        let kind = match inst.class.as_str() {
            "BlockMesh" => "Brick",
            "CylinderMesh" => "Cylinder",
            _ => match inst.properties.get(&"MeshType".into()) {
                Some(Variant::Enum(e)) => self.enum_item_name("MeshType", e.to_u32()).unwrap_or("Head"),
                _ => "Head",
            },
        };
        let shape = |s| PropertyValue::Enum(EnumValue::Shape(s));
        let _ = match kind {
            "Sphere" => tree.set(part, Property::Shape, shape(PartShape::Ball)),
            "Cylinder" | "Head" => tree.set(part, Property::Shape, shape(PartShape::Cylinder)),
            "Wedge" => tree.set(part, Property::Shape, shape(PartShape::Wedge)),
            "FileMesh" => {
                let id =
                    ["MeshId", "MeshContent"].iter().find_map(|k| match inst.properties.get(&(*k).into()) {
                        Some(Variant::ContentId(c)) => Some(c.as_str().to_owned()),
                        Some(Variant::Content(c)) => c.as_uri().map(str::to_owned),
                        Some(Variant::String(s)) => Some(s.clone()),
                        _ => None,
                    });
                let texture = ["TextureId", "TextureContent"].iter().find_map(|k| {
                    match inst.properties.get(&(*k).into()) {
                        Some(Variant::ContentId(c)) => Some(c.as_str().to_owned()),
                        Some(Variant::Content(c)) => c.as_uri().map(str::to_owned),
                        _ => None,
                    }
                });
                if let Some(texture) = texture.filter(|s| !s.is_empty()) {
                    let _ = tree.set(part, Property::MeshTexture, PropertyValue::String(texture));
                }
                match id.filter(|s| !s.is_empty()) {
                    Some(id) => tree.set(part, Property::MeshId, PropertyValue::String(id)),
                    None => Ok(()),
                }
            }
            "CornerWedge" => {
                self.add_file("cornerwedge.obj".to_owned(), || meshes::corner_wedge().into_bytes());
                tree.set(part, Property::MeshId, PropertyValue::String("cornerwedge.obj".to_owned()))
            }
            _ => Ok(()),
        };
    }

    /// Fills the terrain from the file's voxels.
    fn terrain(&mut self, tree: &mut InstanceTree, inst: &Instance, terrain: InstanceId) {
        let expanded = match inst.properties.get(&"VoxelGridAssetContentMap".into()) {
            Some(Variant::BinaryString(b)) => AsRef::<[u8]>::as_ref(b).to_vec(),
            _ => Vec::new(),
        };
        let voxels = match inst.properties.get(&"SmoothGrid".into()) {
            Some(Variant::BinaryString(grid)) => match terrain::decode(AsRef::<[u8]>::as_ref(grid)) {
                Ok(v) => Ok(v),
                Err(terrain::GridError::Header(..)) => Ok(Default::default()),
                Err(e) => Err(e),
            },
            _ => Ok(Default::default()),
        };
        let voxels = match voxels {
            Ok(v) if v.is_empty() && expanded.len() > 9 => {
                terrain::decode_expanded(&expanded, &self.material_names(inst))
            }
            other => other,
        };
        match voxels {
            Ok(voxels) => {
                if voxels.is_empty() && expanded.len() > 9 {
                    self.report.notes.push(EXPANDED_TERRAIN.to_owned());
                }
                let (cells, cut) = terrain::cells(&voxels);
                self.report.terrain_cells += cells.len();
                let _ =
                    tree.edit_voxels(terrain, |v| v.set_cells(cells.into_iter().map(|(c, m)| (c, Some(m)))));
                if cut {
                    self.report.notes.push(format!(
                        "The terrain is bigger than PlayLibre holds at once; only the first {} cells came across.",
                        terrain::MAX_CELLS
                    ));
                }
            }
            Err(e) => self.report.notes.push(format!("The terrain couldn't be read: {e}.")),
        }
    }

    /// The names of a terrain's custom materials, by their number.
    fn material_names(&self, inst: &Instance) -> HashMap<u8, String> {
        let mut out = HashMap::new();
        for child in inst.children().iter().filter_map(|r| self.dom.get_by_ref(*r)) {
            if child.name != "MaterialNames" {
                continue;
            }
            if let Some(Variant::Attributes(a)) = child.properties.get(&"Attributes".into()) {
                for (k, v) in a.iter() {
                    if let (Ok(n), Variant::String(name)) = (k.parse::<u8>(), v) {
                        out.insert(n, name.clone());
                    }
                }
            }
        }
        out
    }

    /// The PlayLibre class for a file's instance, and a part shape it implies.
    fn class_for(&mut self, inst: &Instance) -> (ClassKind, Option<PartShape>) {
        let name = inst.class.as_str();
        // A script that runs on the player's computer is a local script.
        if name == "Script"
            && let Some(Variant::Enum(e)) = inst.properties.get(&"RunContext".into())
            && self.enum_item_name("RunContext", e.to_u32()) == Some("Client")
        {
            return (ClassKind::LocalScript, None);
        }
        if let Some(class) = names::class_from_name(name).filter(|c| c.is_user_creatable() || is_folder(*c)) {
            return (class, None);
        }
        if let Some((class, shape)) = names::stand_in(name) {
            *self.report.stand_ins.entry(name.to_owned()).or_default() += 1;
            return (class, shape);
        }
        *self.report.unknown_classes.entry(name.to_owned()).or_default() += 1;
        if self.db.classes.contains_key(name) {
            // Kept as itself: scripts see its class and properties.
            return (ClassKind::Other, None);
        }
        (ClassKind::Folder, None)
    }

    fn is_service(&self, class: &str) -> bool {
        self.db.classes.get(class).is_some_and(|c| c.tags.contains(&rbx_reflection::ClassTag::Service))
    }

    /// Whether `value` is what the reference platform gives `class.property` anyway, so
    /// leaving it out loses nothing.
    fn is_default(&self, class: &str, property: &str, value: &Variant) -> bool {
        let Some(descriptor) = self.db.classes.get(class) else { return false };
        self.db.find_default_property(descriptor, property).is_some_and(|d| d == value)
    }

    fn enum_item_name(&self, api_enum: &str, value: u32) -> Option<&'static str> {
        let e = self.db.enums.get(api_enum)?;
        e.items.iter().find(|(_, v)| **v == value).map(|(k, _)| *k)
    }

    /// Whether scripts can use `class.property`, by the reflection database.
    fn scriptable(&self, class: &str, property: &str) -> bool {
        if playlibre_instance::lens::MEMBERS.iter().any(|m| m.class == class && m.key == property) {
            return true;
        }
        let mut current = self.db.classes.get(class);
        while let Some(c) = current {
            if let Some(p) = c.properties.get(property) {
                return !matches!(p.scriptability, rbx_reflection::Scriptability::None);
            }
            current = c.superclass.and_then(|s| self.db.classes.get(s));
        }
        false
    }

    /// The API enum a class's property holds, from the reflection database.
    fn enum_of(&self, class: &str, property: &str) -> Option<&'static str> {
        let mut class = self.db.classes.get(class)?;
        loop {
            if let Some(p) = class.properties.get(property) {
                return match p.data_type {
                    rbx_reflection::DataType::Enum(name) => Some(name),
                    _ => None,
                };
            }
            class = self.db.classes.get(class.superclass?)?;
        }
    }

    fn properties(&mut self, tree: &mut InstanceTree, inst: &Instance, id: InstanceId) {
        let Ok(class) = tree.class(id) else { return };
        let file_class = inst.class.as_str();
        let mut entries: Vec<(&str, &Variant)> =
            inst.properties.iter().map(|(k, v)| (k.as_str(), v)).collect();
        entries.sort_unstable_by_key(|(k, _)| *k);
        let moves = migrations::for_class(self.db, file_class);
        for (name, value) in entries {
            if self.special(tree, class, id, name, value) {
                continue;
            }
            // Older files name a part's collision group by its number.
            if let ("CollisionGroupId", Variant::Int32(n)) = (name, value) {
                if !inst.properties.contains_key(&"CollisionGroup".into())
                    && let Some(group) = self.groups.iter().find(|g| i64::from(g.id) == i64::from(*n))
                    && class.has_property(Property::CollisionGroup)
                    && tree
                        .set(id, Property::CollisionGroup, PropertyValue::String(group.name.clone()))
                        .is_ok()
                {
                    self.report.properties += 1;
                }
                continue;
            }
            // The readers move replaced properties onto their new names;
            // PlayLibre mostly knows the older ones.
            let name = match moves.and_then(|m| m.get(name)).copied() {
                Some(migrations::Moved::Address(old)) => old,
                Some(migrations::Moved::Corner(old)) if name == "TopLeftRadius" => old,
                Some(migrations::Moved::Corner(_)) => {
                    // Kept only where it isn't as round as the first corner.
                    let first = match inst.properties.get(&"TopLeftRadius".into()) {
                        Some(Variant::UDim(u)) => (u.scale, u.offset),
                        _ => (0.0, 8),
                    };
                    if matches!(value, Variant::UDim(u) if (u.scale, u.offset) != first) {
                        self.keep(tree, id, file_class, name, value);
                    }
                    continue;
                }
                Some(migrations::Moved::Font(old)) => {
                    self.font(tree, id, name, old, value);
                    continue;
                }
                Some(migrations::Moved::Insets(old)) => {
                    // Insets of none or the device's: the older "ignore the inset".
                    if let Variant::Enum(e) = value
                        && tree.set_extra(id, old, Some(PropertyValue::Bool(e.to_u32() <= 1))).is_ok()
                    {
                        self.report.properties += 1;
                    }
                    name
                }
                None => renamed(name),
            };
            let made = tree.extras(id).ok().and_then(|e| e.get(names::STAND_IN));
            let Some(property) = names::property_from_name(class, name).filter(|p| !names::differs(*p, made))
            else {
                if !ignored(name) && !self.is_default(file_class, name, value) {
                    self.keep(tree, id, file_class, name, value);
                }
                continue;
            };
            if property == Property::Name {
                continue;
            }
            if let Variant::Ref(r) = value {
                if r.is_some() {
                    self.links.push((id, property, *r));
                }
                continue;
            }
            if matches!(value, Variant::NumberSequence(_) | Variant::ColorSequence(_))
                && let Some(text) = rich_value(self.db, value)
            {
                let key = playlibre_instance::sequence_key(name);
                let _ = tree.set_extra(id, &key, Some(PropertyValue::String(text)));
            }
            let Some(template) = class.default_value(property) else { continue };
            let done = self
                .convert(value, &template, file_class, name)
                .is_some_and(|v| tree.set(id, property, v).is_ok());
            if done {
                self.report.properties += 1;
            } else {
                self.report.skip(file_class, name);
            }
        }
    }

    /// Keeps a property PlayLibre has no setting for by name, so scripts
    /// read the file's value.
    fn keep(
        &mut self,
        tree: &mut InstanceTree,
        id: InstanceId,
        file_class: &str,
        name: &str,
        value: &Variant,
    ) {
        // Fluid forces are switched on in the editor only, but the engine
        // needs to know (scripts can read it, too).
        let engine_reads = (file_class, name) == ("Workspace", "FluidForces");
        if !engine_reads && !self.scriptable(file_class, name) {
            self.report.studio_only += 1;
            return;
        }
        // Values the game works out as it runs, not the file's.
        if matches!(
            (file_class, name),
            ("Workspace", "CurrentCamera") | ("Camera", "CameraSubject" | "Focus")
        ) {
            return;
        }
        if let Variant::Ref(r) = value {
            if r.is_some() {
                self.kept_links.push((id, name.to_owned(), *r));
            }
            return;
        }
        let kept = extra_value(value)
            .or_else(|| rich_value(self.db, value).map(PropertyValue::String))
            .is_some_and(|v| tree.set_extra(id, name, Some(v)).is_ok());
        if kept {
            self.report.properties += 1;
        } else {
            self.report.skip(file_class, name);
        }
    }

    /// A text font: kept as the face scripts read (`FontFace`), and as the
    /// older font list's item (`Font`) when it is one of theirs.
    fn font(&mut self, tree: &mut InstanceTree, id: InstanceId, name: &str, old: &str, value: &Variant) {
        let Variant::Font(face) = value else { return };
        if let Some(text) = rich_value(self.db, value) {
            let _ = tree.set_extra(id, name, Some(PropertyValue::String(text)));
            self.report.properties += 1;
        }
        if let Some(n) = migrations::font_number(self.db, face) {
            let _ = tree.set_extra(id, old, Some(PropertyValue::Number(f64::from(n))));
        }
    }

    /// Properties that need more than a straight conversion. Returns
    /// whether `name` was handled.
    fn special(
        &mut self,
        tree: &mut InstanceTree,
        class: ClassKind,
        id: InstanceId,
        name: &str,
        value: &Variant,
    ) -> bool {
        let mut set = |tree: &mut InstanceTree, p: Property, v: PropertyValue| {
            if class.has_property(p) && tree.set(id, p, v).is_ok() {
                self.report.properties += 1;
            }
        };
        if let ("MaterialColors", Variant::MaterialColors(colours)) = (name, value) {
            use std::str::FromStr;
            for m in TERRAIN_COLOURED {
                let Ok(material) = rbx_dom_weak::types::TerrainMaterials::from_str(m) else { continue };
                let c = colours.get_color(material);
                if c != material.default_color() {
                    let colour = PropertyValue::Color3(Color3::from_rgb8(c.r, c.g, c.b));
                    if tree.set_extra(id, &format!("MaterialColor.{m}"), Some(colour)).is_ok() {
                        self.report.properties += 1;
                    }
                }
            }
            return true;
        }
        // The material service's per-material variant names (`PlasticName`):
        // not for scripts, but they choose how parts look.
        if class == ClassKind::MaterialService
            && let Some(material) = name.strip_suffix(playlibre_instance::surface::OVERRIDE_SUFFIX)
            && playlibre_instance::surface::material_from_api_name(material).is_some()
        {
            if let Variant::String(variant) = value
                && !variant.is_empty()
                && tree.set_extra(id, name, Some(PropertyValue::String(variant.clone()))).is_ok()
            {
                self.report.properties += 1;
            }
            return true;
        }
        match (name, value) {
            // Read before anything is made (see `collision`).
            ("CollisionGroups" | "CollisionGroupData", _) if class == ClassKind::Workspace => true,
            // Where a part, attachment or camera is and which way it faces.
            ("CFrame", Variant::CFrame(cf)) if class.has_property(Property::Orientation) => {
                let (pos, turn) = cframe(cf);
                set(tree, Property::Position, PropertyValue::Vec3(pos));
                set(tree, Property::Orientation, PropertyValue::Vec3(turn));
                true
            }
            ("WorldPivotData", Variant::OptionalCFrame(Some(cf))) if class == ClassKind::Model => {
                let (pos, turn) = cframe(cf);
                let _ = tree.set_extra(id, "WorldPivotPosition", Some(PropertyValue::Vec3(pos)));
                let _ = tree.set_extra(id, "WorldPivotOrientation", Some(PropertyValue::Vec3(turn)));
                self.report.properties += 1;
                true
            }
            ("C0" | "C1", Variant::CFrame(cf)) => {
                let (pos, turn) = cframe(cf);
                let (p, o) = if name == "C0" {
                    (Property::C0Position, Property::C0Orientation)
                } else {
                    (Property::C1Position, Property::C1Orientation)
                };
                set(tree, p, PropertyValue::Vec3(pos));
                set(tree, o, PropertyValue::Vec3(turn));
                true
            }
            // Scripts saved by newer Studios say whether they're on, not off.
            ("Enabled", Variant::Bool(on)) if class.has_property(Property::Disabled) => {
                set(tree, Property::Disabled, PropertyValue::Bool(!on));
                true
            }
            ("Attributes", Variant::Attributes(attributes)) => {
                for (key, raw) in attributes.iter() {
                    let v = attribute_value(self.db, raw);
                    if !v.is_some_and(|v| tree.set_attribute(id, key, Some(v)).is_ok()) {
                        self.report.skip("Attribute", key);
                    }
                }
                true
            }
            ("Properties", Variant::Attributes(properties)) => {
                for (key, raw) in properties.iter() {
                    let v = attribute_value(self.db, raw);
                    let key = format!("{}{key}", playlibre_instance::STYLE_PROPERTY);
                    if v.is_some_and(|v| tree.set_extra(id, &key, Some(v)).is_ok()) {
                        self.report.properties += 1;
                    }
                }
                true
            }
            // What the part is made of, when not its material's.
            ("CustomPhysicalProperties", Variant::PhysicalProperties(p)) => {
                if let rbx_dom_weak::types::PhysicalProperties::Custom(c) = p
                    && class.has_property(Property::Material)
                {
                    let custom = playlibre_instance::physical::Physical::from_array([
                        c.density(),
                        c.friction(),
                        c.elasticity(),
                        c.friction_weight(),
                        c.elasticity_weight(),
                    ]);
                    if playlibre_instance::physical::set_custom(tree, id, Some(custom)).is_ok() {
                        self.report.properties += 1;
                    }
                }
                true
            }
            ("Tags", Variant::Tags(tags)) => {
                for tag in tags.iter() {
                    let _ = tree.add_tag(id, tag);
                }
                true
            }
            // A shape that came from the class (a wedge part) wins over the file's.
            ("Shape" | "shape", _)
                if class == ClassKind::Part
                    && tree
                        .get(id, Property::Shape)
                        .is_ok_and(|s| s != PropertyValue::Enum(EnumValue::Shape(PartShape::Block))) =>
            {
                true
            }
            _ => false,
        }
    }

    fn convert(
        &self,
        value: &Variant,
        template: &PropertyValue,
        class: &str,
        name: &str,
    ) -> Option<PropertyValue> {
        Some(match template {
            PropertyValue::Bool(_) => PropertyValue::Bool(match value {
                Variant::Bool(b) => *b,
                _ => return None,
            }),
            PropertyValue::Number(_) => PropertyValue::Number(number(value)?),
            PropertyValue::String(_) => PropertyValue::String(match value {
                Variant::String(s) => s.clone(),
                Variant::ContentId(c) => c.as_str().to_owned(),
                Variant::Content(c) => c.as_uri().unwrap_or_default().to_owned(),
                Variant::BinaryString(b) => String::from_utf8(AsRef::<[u8]>::as_ref(b).to_vec()).ok()?,
                Variant::Enum(e) => self.enum_item_name(self.enum_of(class, name)?, e.to_u32())?.to_owned(),
                _ => return None,
            }),
            PropertyValue::Vec3(_) => PropertyValue::Vec3(match value {
                Variant::Vector3(v) => Vec3::new(v.x, v.y, v.z),
                Variant::Vector3int16(v) => Vec3::new(f32::from(v.x), f32::from(v.y), f32::from(v.z)),
                _ => return None,
            }),
            PropertyValue::Color3(_) => PropertyValue::Color3(match value {
                Variant::Color3(c) => Color3::new(c.r, c.g, c.b),
                Variant::Color3uint8(c) => Color3::from_rgb8(c.r, c.g, c.b),
                Variant::ColorSequence(seq) => {
                    let c = seq.keypoints.first()?.color;
                    Color3::new(c.r, c.g, c.b)
                }
                Variant::BrickColor(b) => {
                    let c = b.to_color3uint8();
                    Color3::from_rgb8(c.r, c.g, c.b)
                }
                _ => return None,
            }),
            PropertyValue::Vec2(_) => PropertyValue::Vec2(match value {
                Variant::Vector2(v) => Vec2::new(v.x, v.y),
                // A particle emitter's Lifetime and Speed: least and most.
                Variant::NumberRange(r) => Vec2::new(r.min, r.max),
                Variant::Vector2int16(v) => Vec2::new(f32::from(v.x), f32::from(v.y)),
                _ => return None,
            }),
            PropertyValue::UDim2(_) => PropertyValue::UDim2(match value {
                Variant::UDim2(u) => udim2(u),
                _ => return None,
            }),
            PropertyValue::UDim(_) => PropertyValue::UDim(match value {
                Variant::UDim(u) => UDim::new(u.scale, u.offset as f32),
                _ => return None,
            }),
            PropertyValue::Enum(ours) => {
                let raw = match value {
                    Variant::Enum(e) => e.to_u32(),
                    Variant::EnumItem(e) => e.value,
                    _ => return None,
                };
                let item = self.enum_item_name(self.enum_of(class, name)?, raw)?;
                PropertyValue::Enum(names::enum_item_from_name(ours.kind(), item)?)
            }
            PropertyValue::Ref(_) => return None,
        })
    }

    /// Sets the links (a model's primary part, a weld's parts…) now that
    /// everything they point at exists.
    fn finish(&mut self, tree: &mut InstanceTree) {
        for (id, name, target) in std::mem::take(&mut self.kept_links) {
            match self.made.get(&target) {
                Some(t) if tree.set_extra(id, &name, Some(PropertyValue::Ref(Some(*t)))).is_ok() => {
                    self.report.properties += 1;
                }
                _ => {
                    let class = tree.class(id).map(names::class_name).unwrap_or("?");
                    self.report.skip(class, &name);
                }
            }
        }
        if collision::matter(&self.groups) {
            let text = collision::to_text(&self.groups);
            let _ = tree.set_extra(tree.workspace(), COLLISION_GROUPS, Some(PropertyValue::String(text)));
        }
        for (id, property, target) in std::mem::take(&mut self.links) {
            match self.made.get(&target) {
                Some(t) if tree.set(id, property, PropertyValue::Ref(Some(*t))).is_ok() => {
                    self.report.properties += 1;
                }
                _ => {
                    let class = tree.class(id).map(names::class_name).unwrap_or("?");
                    self.report.skip(class, names::property_name(property));
                }
            }
        }
    }
}

/// Where a place's collision groups are kept on the workspace, as
/// `CollisionGroups` text (`name^number^mask`, separated by `\`), for
/// scripts' physics service to start from.
pub const COLLISION_GROUPS: &str = "CollisionGroups";

/// The folder in server storage animations saved beside a file go in.
pub const ANIMATIONS_FOLDER: &str = "Animations from files";

/// Brings the keyframe sequence in an animation file into the server's
/// storage, marked as what animations with address `address` play.
/// Returns it and how many instances were made.
fn keep_sequence(tree: &mut InstanceTree, dom: &WeakDom, address: &str) -> Option<(InstanceId, usize)> {
    let sequence = dom.descendants().find(|i| i.class == "KeyframeSequence")?;
    let storage = tree.service(ClassKind::ServerStorage)?;
    let holder = match tree.find_first_child(storage, ANIMATIONS_FOLDER) {
        Ok(Some(f)) => f,
        _ => {
            let f = tree.create(ClassKind::Folder, ANIMATIONS_FOLDER).ok()?;
            tree.set_parent(f, Some(storage)).ok()?;
            f
        }
    };
    // The same address again replaces the older sequence.
    for old in tree.children(holder).map(<[InstanceId]>::to_vec).unwrap_or_default() {
        if tree.extra_text(old, playlibre_instance::ANIMATION_ASSET) == Some(address) {
            let _ = tree.destroy(old);
        }
    }
    let mut importer = Importer::new(dom);
    let made = importer.instance(tree, sequence, holder)?;
    importer.finish(tree);
    let _ = tree.set_extra(
        made,
        playlibre_instance::ANIMATION_ASSET,
        Some(PropertyValue::String(address.to_owned())),
    );
    Some((made, importer.report.instances))
}

/// Whether `bytes` is an animation file: one holding a keyframe sequence.
pub fn is_animation_file(bytes: &[u8]) -> bool {
    read_dom(bytes).is_ok_and(|dom| dom.descendants().any(|i| i.class == "KeyframeSequence"))
}

/// Adds the animation in an animation file to a game, so animations with
/// address `address` play it (see [`ANIMATIONS_FOLDER`]). Returns the
/// keyframe sequence.
pub fn import_animation(tree: &mut InstanceTree, bytes: &[u8], address: &str) -> Result<InstanceId, String> {
    let dom = read_dom(bytes).map_err(|e| e.to_string())?;
    keep_sequence(tree, &dom, address)
        .map(|(made, _)| made)
        .ok_or_else(|| "it holds no animation (keyframe sequence)".to_owned())
}

/// The keyframe sequence in an animation file, as a PlayLibre model (see
/// `playlibre_instance::place::save_model`). This is how players'
/// computers read animation files (see `playlibre_script::set_animation_reader`).
pub fn animation_model(bytes: &[u8]) -> Option<String> {
    let dom = read_dom(bytes).ok()?;
    let mut tree = InstanceTree::new();
    let (made, _) = keep_sequence(&mut tree, &dom, "")?;
    let _ = tree.set_extra(made, playlibre_instance::ANIMATION_ASSET, None);
    playlibre_instance::place::save_model(&tree, made).ok()
}

const EXPANDED_TERRAIN: &str =
    "This place's terrain is kept online, so the file has no terrain to bring across.";

fn is_folder(class: ClassKind) -> bool {
    matches!(class, ClassKind::StarterPlayerScripts | ClassKind::StarterCharacterScripts)
}

/// Properties every file has that PlayLibre has no use for, left out of the report.
fn ignored(name: &str) -> bool {
    matches!(
        name,
        "Archivable"
            | "SourceAssetId"
            | "UniqueId"
            | "HistoryId"
            | "Capabilities"
            | "DefinesCapabilities"
            | "ScriptGuid"
            | "LinkedSource"
            | "RunContext"
            | "WorldPivotData"
            | "ModelMeshCFrame"
            | "ModelMeshData"
            | "ModelMeshSize"
            | "NeedsPivotMigration"
            | "LevelOfDetail"
            | "ModelStreamingMode"
            | "BrickColor"
            | "RootPriority"
            | "AttributesSerialize"
            | "Tags"
            | "FormFactor"
            | "formFactorRaw"
            | "Locked"
            // Read separately (a union's shape, the terrain), or how Studio
            // keeps them, which PlayLibre works out for itself.
            | "MeshData"
            | "PhysicsData"
            | "ChildData"
            | "InitialSize"
            | "PhysicalConfigData"
            | "RenderFidelity"
            | "CollisionFidelity"
            | "UsePartColor"
            | "SmoothGrid"
            | "VoxelGridAssetContentMap"
            | "PhysicsGrid"
            | "MaterialColors"
    ) || name.ends_with("Surface")
        || name.ends_with("SurfaceInput")
        || name.ends_with("ParamA")
        || name.ends_with("ParamB")
}

/// Saved properties nothing here reads, left out as a binary file is read.
fn unused(name: &str) -> bool {
    matches!(
        name,
        "SourceAssetId"
            | "UniqueId"
            | "HistoryId"
            | "Capabilities"
            | "ScriptGuid"
            | "LinkedSource"
            | "ModelMeshCFrame"
            | "ModelMeshData"
            | "ModelMeshSize"
            | "NeedsPivotMigration"
            | "LevelOfDetail"
            | "formFactorRaw"
            | "RenderFidelity"
            | "CollisionFidelity"
            | "UsePartColor"
            | "PhysicsGrid"
    ) || ["Top", "Bottom", "Left", "Right", "Front", "Back"].iter().any(|face| {
        name.strip_prefix(face)
            .is_some_and(|rest| matches!(rest, "Surface" | "SurfaceInput" | "ParamA" | "ParamB"))
    })
}

/// Newer names for properties PlayLibre knows by their older names, beyond
/// the ones the readers move (see `migrations`).
fn renamed(name: &str) -> &str {
    match name {
        "ConstrainedValue" => "Value",
        other => other,
    }
}

/// The bytes of a binary property, however the file stored them.
/// The number in `rbxassetid://123` or `https://assets.example/asset/?id=123`.
fn asset_number(url: &str) -> Option<String> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = match lower.strip_prefix("rbxassetid://") {
        Some(rest) => rest,
        None => &lower[lower.find("id=")? + 3..],
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

/// Terrain materials whose colour a place can change.
const TERRAIN_COLOURED: [&str; 21] = [
    "Grass",
    "Slate",
    "Concrete",
    "Brick",
    "Sand",
    "WoodPlanks",
    "Rock",
    "Glacier",
    "Snow",
    "Sandstone",
    "Mud",
    "Basalt",
    "Ground",
    "CrackedLava",
    "Asphalt",
    "Cobblestone",
    "Ice",
    "LeafyGrass",
    "Salt",
    "Limestone",
    "Pavement",
];

/// A property PlayLibre has no setting for, as a value it can keep:
/// enumeration items and brick colours as their numbers.
fn extra_value(value: &Variant) -> Option<PropertyValue> {
    Some(match value {
        Variant::Bool(b) => PropertyValue::Bool(*b),
        Variant::String(s) => PropertyValue::String(s.clone()),
        Variant::ContentId(c) => PropertyValue::String(c.as_str().to_owned()),
        Variant::Content(c) => PropertyValue::String(c.as_uri().unwrap_or_default().to_owned()),
        Variant::Vector3(v) => PropertyValue::Vec3(Vec3::new(v.x, v.y, v.z)),
        Variant::Vector3int16(v) => {
            PropertyValue::Vec3(Vec3::new(f32::from(v.x), f32::from(v.y), f32::from(v.z)))
        }
        Variant::Color3(c) => PropertyValue::Color3(Color3::new(c.r, c.g, c.b)),
        Variant::Color3uint8(c) => PropertyValue::Color3(Color3::from_rgb8(c.r, c.g, c.b)),
        Variant::Vector2(v) => PropertyValue::Vec2(Vec2::new(v.x, v.y)),
        Variant::UDim2(u) => PropertyValue::UDim2(udim2(u)),
        Variant::UDim(u) => PropertyValue::UDim(UDim::new(u.scale, u.offset as f32)),
        Variant::BrickColor(b) => PropertyValue::Number(f64::from(*b as u16)),
        Variant::Enum(e) => PropertyValue::Number(f64::from(e.to_u32())),
        Variant::Float32(_) | Variant::Float64(_) | Variant::Int32(_) | Variant::Int64(_) => {
            PropertyValue::Number(number(value)?)
        }
        _ => return None,
    })
}

/// A value with no kind of its own in PlayLibre (a CFrame, a curve, a
/// font...), as the text it keeps such values as (see
/// [`playlibre_instance::RICH_ATTRIBUTE`]); scripts read it back as the value.
fn rich_value(db: &rbx_reflection::ReflectionDatabase<'_>, value: &Variant) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut put = |kind: &str, numbers: &[f32]| {
        out.push(kind.to_owned());
        out.extend(numbers.iter().map(|n| format!("{n}")));
    };
    match value {
        Variant::NumberRange(r) => put("NumberRange", &[r.min, r.max]),
        Variant::NumberSequence(s) => {
            let numbers: Vec<f32> = s.keypoints.iter().flat_map(|k| [k.time, k.value]).collect();
            put("NumberSequence", &numbers);
        }
        Variant::ColorSequence(s) => {
            let numbers: Vec<f32> =
                s.keypoints.iter().flat_map(|k| [k.time, k.color.r, k.color.g, k.color.b]).collect();
            put("ColorSequence", &numbers);
        }
        Variant::Rect(r) => put("Rect", &[r.min.x, r.min.y, r.max.x, r.max.y]),
        Variant::CFrame(cf) | Variant::OptionalCFrame(Some(cf)) => {
            let (p, m) = (cf.position, cf.orientation);
            put("CFrame", &[p.x, p.y, p.z, m.x.x, m.x.y, m.x.z, m.y.x, m.y.y, m.y.z, m.z.x, m.z.y, m.z.z]);
        }
        Variant::Ray(r) => {
            let (o, d) = (r.origin, r.direction);
            put("Ray", &[o.x, o.y, o.z, d.x, d.y, d.z]);
        }
        Variant::Faces(f) => {
            out.push("Faces".to_owned());
            let names = [(1, "Right"), (2, "Top"), (4, "Back"), (8, "Left"), (16, "Bottom"), (32, "Front")];
            out.extend(names.iter().filter(|(b, _)| f.bits() & b != 0).map(|(_, n)| (*n).to_owned()));
        }
        Variant::Axes(a) => {
            out.push("Axes".to_owned());
            let names = [(1, "X"), (2, "Y"), (4, "Z")];
            out.extend(names.iter().filter(|(b, _)| a.bits() & b != 0).map(|(_, n)| (*n).to_owned()));
        }
        // The family last: it's an address, which could hold anything.
        Variant::Font(f) => {
            out.push("Font".to_owned());
            out.push(format!("{:?}", f.weight));
            out.push(format!("{:?}", f.style));
            out.push(f.family.clone());
        }
        Variant::EnumItem(e) => {
            let list = db.enums.get(e.ty.as_str())?;
            let item = list.items.iter().find(|(_, v)| **v == e.value)?.0;
            out.extend(["EnumItem".to_owned(), e.ty.clone(), (*item).to_owned()]);
        }
        _ => return None,
    }
    Some(format!("{}{}", playlibre_instance::RICH_ATTRIBUTE, out.join(" ")))
}

fn number(value: &Variant) -> Option<f64> {
    Some(match value {
        // A curve over time (a beam's or particles' transparency): where it starts.
        Variant::NumberSequence(seq) => f64::from(seq.keypoints.first()?.value),
        Variant::NumberRange(range) => f64::from(range.min),
        Variant::Float32(n) => f64::from(*n),
        Variant::Float64(n) => *n,
        Variant::Int32(n) => f64::from(*n),
        Variant::Int64(n) => *n as f64,
        _ => return None,
    })
}

fn udim2(u: &rbx_dom_weak::types::UDim2) -> UDim2 {
    UDim2::new(u.x.scale, u.x.offset as f32, u.y.scale, u.y.offset as f32)
}

/// A file's CFrame as a position and an orientation in degrees.
fn cframe(cf: &rbx_dom_weak::types::CFrame) -> (Vec3, Vec3) {
    let p = cf.position;
    // The file stores the matrix by rows; a rotation here is by columns.
    let m = cf.orientation;
    let turn = Rotation {
        x: Vec3::new(m.x.x, m.y.x, m.z.x),
        y: Vec3::new(m.x.y, m.y.y, m.z.y),
        z: Vec3::new(m.x.z, m.y.z, m.z.z),
    };
    (Vec3::new(p.x, p.y, p.z), turn.to_orientation())
}

fn attribute_value(db: &rbx_reflection::ReflectionDatabase<'_>, raw: &Variant) -> Option<PropertyValue> {
    match raw {
        Variant::Bool(b) => Some(PropertyValue::Bool(*b)),
        Variant::Float32(n) => Some(PropertyValue::Number(f64::from(*n))),
        Variant::Float64(n) => Some(PropertyValue::Number(*n)),
        Variant::Int32(n) => Some(PropertyValue::Number(f64::from(*n))),
        Variant::String(s) => Some(PropertyValue::String(s.clone())),
        Variant::BinaryString(b) => {
            String::from_utf8(AsRef::<[u8]>::as_ref(b).to_vec()).ok().map(PropertyValue::String)
        }
        Variant::BrickColor(b) => {
            let c = b.to_color3uint8();
            Some(PropertyValue::Color3(Color3::from_rgb8(c.r, c.g, c.b)))
        }
        Variant::Vector3(v) => Some(PropertyValue::Vec3(Vec3::new(v.x, v.y, v.z))),
        Variant::Vector2(v) => Some(PropertyValue::Vec2(Vec2::new(v.x, v.y))),
        Variant::Color3(c) => Some(PropertyValue::Color3(Color3::new(c.r, c.g, c.b))),
        Variant::UDim2(u) => Some(PropertyValue::UDim2(udim2(u))),
        Variant::UDim(u) => Some(PropertyValue::UDim(UDim::new(u.scale, u.offset as f32))),
        other => rich_value(db, other).map(PropertyValue::String),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_reflection::{PropertyKind, PropertySerialization};

    #[test]
    fn left_out_properties_are_ones_nothing_reads() {
        let db = rbx_reflection_database::get_bundled();
        for class in db.classes.values() {
            for (name, p) in &class.properties {
                let saved_as = match &p.kind {
                    PropertyKind::Canonical { serialization: PropertySerialization::SerializesAs(s) } => *s,
                    _ => *name,
                };
                if !unused(saved_as) {
                    continue;
                }
                assert!(
                    !matches!(
                        &p.kind,
                        PropertyKind::Canonical { serialization: PropertySerialization::Migrate(_) }
                    ),
                    "{}.{name} moves to a newer property",
                    class.name
                );
                assert!(ignored(name), "{}.{name}", class.name);
                for &kind in ClassKind::ALL {
                    assert!(names::property_from_name(kind, name).is_none(), "{kind:?}.{name}");
                }
            }
        }
    }
}
