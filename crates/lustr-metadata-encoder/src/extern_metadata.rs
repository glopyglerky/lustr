// Copyright the Rust Project Developers. Licensed under MIT OR Apache-2.0.
// Bounded reads from rustc_metadata's v12 decoder and table formats.
// Source slices and exact version are recorded in source-slices.json.
use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    vec::Vec,
};

use crate::{Sdk, upstream::{predefined_symbols::PREDEFINED_SYMBOLS, schema}};

struct Read<'a> {
    bytes: &'a [u8],
    at: usize,
    node: usize,
    previous: Option<usize>,
}

impl<'a> Read<'a> {
    fn new(bytes: &'a [u8], at: usize) -> Self {
        Self { bytes, at, node: at, previous: None }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(len)?;
        let part = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(part)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn leb(&mut self) -> Option<usize> {
        let mut result = 0usize;
        for shift in (0..usize::BITS).step_by(7) {
            let byte = self.byte()?;
            let low = usize::from(byte & 127);
            if low > usize::MAX >> shift {
                return None;
            }
            result |= low << shift;
            if byte < 128 {
                return Some(result);
            }
        }
        None
    }

    fn text(&mut self) -> Option<&'a str> {
        let len = self.leb()?;
        let text = core::str::from_utf8(self.take(len)?).ok()?;
        (self.byte()? == 0xc1).then_some(text)
    }

    fn symbol(&mut self) -> Option<&'a str> {
        match self.byte()? {
            0 => self.text(),
            1 => {
                let target = self.leb()?;
                (target < self.at).then_some(())?;
                Self::new(self.bytes, target).text()
            }
            2 => PREDEFINED_SYMBOLS.get(self.leb()?).copied(),
            _ => None,
        }
    }

    fn lazy(&mut self) -> Option<usize> {
        let distance = self.leb()?;
        let at = match self.previous {
            None => self.node.checked_sub(distance)?,
            Some(previous) => previous.checked_add(distance)?,
        };
        (0 < at && at <= self.node).then_some(())?;
        self.previous = Some(at);
        Some(at)
    }

    fn array(&mut self) -> Option<(usize, usize)> {
        let len = self.leb()?;
        if len == 0 {
            return Some((0, 0));
        }
        Some((self.lazy()?, len))
    }

    fn scalar_type(&mut self) -> Option<crate::ScalarType> {
        use crate::ScalarType;
        let start = self.at;
        self.decode_abbreviated(|ty| {
            let direct = ty.at;
            let result = match ty.byte()? {
                0 => ScalarType::Bool,
                1 => ScalarType::Char,
                tag @ (2 | 3) => ScalarType::Integer(crate::IntegerType::from_metadata_tags(&[tag, ty.byte()?])?),
                _ => return None,
            };
            // A reference to a previous tag must include its entire payload.
            (direct == start || ty.at <= start).then_some(result)
        })
    }

    fn integer_type(&mut self) -> Option<crate::IntegerType> {
        match self.scalar_type()? {
            crate::ScalarType::Integer(kind) => Some(kind),
            _ => None,
        }
    }

    fn array_length(&mut self) -> Option<u64> {
        // A const is a value here, not a type abbreviation. Its usize
        // type may itself refer to a previously decoded type record.
        (self.byte()? == 5 && self.integer_type()? == crate::IntegerType::Usize
            && self.take(2)? == [0, 8]).then_some(())?;
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    // The inline field and its query-table entry must describe the same
    // visibility. Reject restrictions to any scope other than the owner.
    fn field_access(&mut self, krate: &IndexedCrate<'_>, field: usize, parent: usize) -> Option<bool> {
        let mut query = krate.record("visibility", field)?;
        let public = match (self.byte()?, query.byte()?) {
            (0, 0) => true,
            (1, 1) if self.local_def()? == parent && query.leb()? == parent => false,
            _ => return None,
        };
        (self.take(3)? == [0, 1, 0]).then_some(public)
    }

    fn local_def(&mut self) -> Option<usize> {
        (self.leb()? == 0).then_some(())?;
        self.leb()
    }

    // Pinned rustc_middle::ty::codec reserves tags >= 128 for prior
    // type/predicate records. Read one record from the original cursor or
    // the original, un-abbreviated start of the referenced record.
    fn decode_abbreviated<T>(&mut self, decode: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let start = self.at;
        if *self.bytes.get(start)? < 128 {
            return decode(self);
        }
        let target = self.leb()?.checked_sub(128)?;
        (target < start && *self.bytes.get(target)? < 128).then_some(())?;
        decode(&mut Self::new(self.bytes, target))
    }

    fn early_region(&mut self, lifetime: (usize, &str)) -> Option<()> {
        (self.byte()? == 0 && self.leb()? == lifetime.0 && self.symbol()? == lifetime.1).then_some(())
    }

    fn parameter(&mut self, slot: usize, name: &str) -> Option<()> {
        self.decode_abbreviated(|ty| {
            (ty.byte()? == 24 && ty.leb()? == slot && ty.symbol()? == name).then_some(())
        })
    }

    fn self_type(&mut self) -> Option<()> {
        self.decode_abbreviated(|ty| {
            (ty.byte()? == 24 && ty.leb()? == 0 && ty.symbol()? == "Self").then_some(())
        })
    }

    fn skip_span(&mut self) -> Option<()> {
        let tag = self.byte()?;
        let width = usize::from(tag >> 3);
        if tag & 3 == 3 {
            (width <= 8).then_some(())?;
            self.take(width)?;
        } else {
            if tag & 4 == 0 { self.leb()?; } // SyntaxContext
            if tag & 3 != 2 {
                self.leb()?; // BytePos
                if width == 31 { self.leb()?; }
                self.leb()?; // File
                if tag & 3 == 1 { self.leb()?; } // Foreign crate
            }
        }
        Some(())
    }
}

struct Table {
    at: usize,
    packed: bool,
    width: usize,
    len: usize,
}

impl Table {
    fn read(reader: &mut Read<'_>) -> Option<Self> {
        let width = reader.leb()?;
        let len = reader.leb()?;
        Some(Self { at: reader.lazy()?, packed: width & 1 != 0, width: width >> 1, len })
    }

    fn value<const N: usize>(&self, bytes: &[u8], mut index: usize) -> Option<[u8; N]> {
        let mut value = [0; N];
        if index >= self.len || self.width == 0 {
            return Some(value);
        }
        (self.width <= N).then_some(())?;
        let mut start = self.at;
        if self.packed {
            let entry = start.checked_add((index / 64).checked_mul(12)?)?;
            let mut cursor = Read::new(bytes, entry);
            let bitmap = u64::from_le_bytes(cursor.take(8)?.try_into().ok()?);
            let base = u32::from_le_bytes(cursor.take(4)?.try_into().ok()?) as usize;
            let bit = 1u64 << (index % 64);
            if bitmap & bit == 0 {
                return Some(value);
            }
            index = base.checked_add((bitmap & (bit - 1)).count_ones() as usize)?;
            start = start.checked_add(self.len.div_ceil(64).checked_mul(12)?)?;
        }
        start = start.checked_add(index.checked_mul(self.width)?)?;
        value[..self.width].copy_from_slice(bytes.get(start..start.checked_add(self.width)?)?);
        Some(value)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ScalarFunction<'a> {
    pub no_mangle: bool,
    pub extern_c: bool,
    /// Parent module name, original Rust DefPathHash and declared visibility.
    /// Reexports always reference this child's original definition.
    pub module: Option<(&'a str, u64, bool)>,
    pub const_body: Option<crate::ScalarBody>,
    pub impl_ordinal: u32,
    pub name: &'a str,
    pub parameters: Vec<crate::InputType<crate::ScalarType>>,
    pub result: crate::ScalarType,
    pub path_hash: u64,
}

#[derive(Debug)]
pub struct RecordDefinition<'a> {
    pub layout: crate::RecordLayout,
    pub must_use: bool,
    pub constructor: Option<crate::StructCtor>,
    pub variants: Option<Vec<crate::VariantDefinition<&'a str>>>,
    pub module: Option<(&'a str, u64, bool)>,
    pub name: &'a str,
    pub path_hash: u64,
    pub parameters: Vec<&'a str>,
    pub fields: Vec<(&'a str, crate::FieldType, bool)>,
    pub methods: Vec<ScalarFunction<'a>>,
}

#[derive(Debug)]
pub struct TransferDefinition<'a> {
    pub has_receiver: bool,
    pub owner: Option<u64>,
    pub module: Option<(&'a str, u64, bool)>,
    pub name: &'a str,
    pub path_hash: u64,
    pub parameters: Vec<&'a str>,
    pub inputs: Vec<crate::FieldType>,
    pub output: crate::FieldType,
    pub projected: bool,
    pub moves: Vec<u32>,
}

#[derive(Debug)]
pub struct ScalarConstant<'a> {
    pub module: Option<(&'a str, u64, bool)>,
    pub name: &'a str,
    pub path_hash: u64,
    pub ty: crate::ScalarType,
    pub bits: crate::ConstantBits,
}

/// Pinned Res::Def tags. These differ from the DefKind table encodings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PublicKind {
    Record = 1,
    Enum = 3,
    Alias = 6,
    Function = 11,
    Constant = 12,
}

impl PublicKind {
    fn decode(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::Record),
            3 => Some(Self::Enum),
            6 => Some(Self::Alias),
            11 => Some(Self::Function),
            12 => Some(Self::Constant),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct TraitDefinition<'a> {
    pub name: &'a str,
    pub path_hash: u64,
    pub methods: Vec<(&'a str, u64, crate::InputType<()>, crate::ScalarType)>,
    pub implementations: Vec<TraitImplementation<'a>>,
}

#[derive(Debug)]
pub struct TraitImplementation<'a> {
    pub path_hash: u64,
    pub subject: crate::TraitSubject<crate::ScalarType>,
    pub methods: Vec<ScalarFunction<'a>>,
}

#[derive(Debug)]
pub struct ScalarCrate<'a> {
    pub target: crate::MetadataTarget,
    /// True only after matching the complete standard SDK dependency set.
    pub standard: bool,
    pub code_free: bool,
    pub constants: Vec<ScalarConstant<'a>>,
    /// Root aliases reference existing definitions, never new symbols.
    pub reexports: Vec<(&'a str, u64)>,
    /// Deferred joins to the validated dependency list and its original DefIndex.
    pub imported_exports: Vec<(&'a str, usize, usize, PublicKind)>,
    /// Public root definitions keyed by their actual metadata DefIndex.
    pub public_items: BTreeMap<usize, (PublicKind, u64)>,
    pub name: &'a str,
    pub stable_id: u64,
    pub svh: [u8; 16],
    pub filename_suffix: &'a str,
    pub requires_abort: bool,
    pub functions: Vec<ScalarFunction<'a>>,
    pub aliases: Vec<(&'a str, u64, crate::ScalarType)>,
    pub templates: Vec<TransferDefinition<'a>>,
    pub traits: Vec<TraitDefinition<'a>>,
    pub records: Vec<RecordDefinition<'a>>,
    pub dependencies: Vec<ScalarDependency<'a>>,
}

#[derive(Debug)]
pub struct ScalarDependency<'a> {
    ordinal: usize,
    pub name: &'a str,
    pub svh: [u8; 16],
    pub filename_suffix: &'a str,
}

impl ScalarCrate<'_> {
    pub fn method_symbol(&self, owner: &str, method: &ScalarFunction<'_>) -> String {
        crate::identity::nested_value_symbol(method.name, self.name, self.stable_id,
            Some((owner, method.impl_ordinal)), method.module.map(|m| m.0))
    }

    pub fn trait_symbol(&self, family: &str, subject: crate::TraitSubject<crate::ScalarType>, method: &ScalarFunction<'_>) -> String {
        let (name, primitive) = match subject {
            crate::TraitSubject::Record(slot) => (self.records[slot as usize].name, None),
            crate::TraitSubject::Scalar(kind) => ("", Some(kind)),
        };
        crate::identity::trait_symbol(method.name, self.name, self.stable_id, family, name, method.impl_ordinal, primitive)
    }

    pub fn function_symbol(&self, function: &ScalarFunction<'_>) -> String {
        if function.no_mangle { return function.name.into(); }
        if let Some((module, _, _)) = function.module {
            crate::identity::nested_value_symbol(function.name, self.name, self.stable_id, None, Some(module))
        } else {
            self.symbol(function.name)
        }
    }

    pub fn symbol(&self, name: &str) -> String {
        crate::identity::function_symbol(name, self.name, self.stable_id)
    }
}

/// Read the supported scalar interface from full metadata on the pinned host.
/// The caller joins the crate name, filename and actual Cargo graph before exposing it.
pub fn read_scalar_crate<'a>(bytes: &'a [u8], sdk: &Sdk) -> Option<ScalarCrate<'a>> {
    read_crate(bytes, sdk, false)
}

/// Preserve non-SDK dependency identities so the executable loader can bind
/// them to actual Cargo artifacts before publishing any definitions.
pub fn read_link_crate<'a>(bytes: &'a [u8], sdk: &Sdk) -> Option<ScalarCrate<'a>> {
    read_crate(bytes, sdk, true)
}

struct IndexedCrate<'a> {
    identity: ScalarCrate<'a>,
    data: &'a [u8],
    tables: BTreeMap<&'static str, Table>,
    traits: (usize, usize),
    trait_impls: (usize, usize),
}

impl IndexedCrate<'_> {
    fn value<const N: usize>(&self, name: &str, index: usize) -> Option<[u8; N]> {
        self.tables.get(name)?.value(self.data, index)
    }

    fn position(&self, name: &str, index: usize) -> Option<usize> {
        native_size(&self.value::<16>(name, index)?[..8])
    }

    fn array(&self, name: &str, index: usize) -> Option<(usize, usize)> {
        read_interleaved(self.value(name, index)?)
    }
}

pub(crate) fn read_core_identity(
    head: &[u8], tail: &[u8], len: usize, expected_version: &str, expected_hash: &[u8; 16],
    target: crate::MetadataTarget,
) -> Option<(u64, [usize; 2])> {
    let base = len.checked_sub(tail.len())?;
    let tail = tail.strip_suffix(b"rust-end-file")?;
    (head.len() <= len && head.starts_with(schema::METADATA_HEADER)).then_some(())?;
    let mut prefix = Read::new(head, 8);
    let root = native_size(prefix.take(8)?)?;
    let unhashed = native_size(prefix.take(8)?)?;
    (prefix.take(16)? == expected_hash && prefix.text()?.strip_prefix("rustc ")? == expected_version
        && prefix.at < root && root < unhashed).then_some(())?;
    let mut r = Read::new(tail.get(..unhashed.checked_sub(base)?)?, root.checked_sub(base)?);
    r.node = root; // Lazy distances reference the absolute CrateRoot position.
    (r.byte()? == 0 && r.text()? == target.triple()).then_some(())?;
    // A symbol backreference is also absolute. Never interpret one
    // relative to the start of a retained tail.
    let name = if base != 0 && r.bytes.get(r.at) == Some(&1) {
        r.byte()?;
        let at = r.leb()?;
        (at < base + r.at).then_some(())?;
        Read::new(head, at).text()?
    } else { r.symbol()? };
    (name == "core" && r.take(2)? == [0, 0]).then_some(())?;
    let stable = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
    (r.byte()? == 0).then_some(())?; // No required panic strategy.
    r.take(6)?;
    // Skip external items, dependencies, dylib formats, library features,
    // and stability implications in the pinned CrateRoot field order.
    for _ in 0..5 {
        r.array()?;
    }
    let (at, count) = r.array()?;
    (count <= 256).then_some(())?;
    let mut result = [None; 2];
    let mut lang_items = Read::new(&head[..head.len().min(unhashed)], at);
    for _ in 0..count {
        let def = lang_items.leb()?;
        let tag = usize::from(lang_items.byte()?);
        if let Some(slot) = result.get_mut(tag) {
            (def != 0 && slot.replace(def).is_none()).then_some(())?;
        }
    }
    Some((stable, [result[0]?, result[1]?])) // Pinned LangItem::{Sized, MetaSized}.
}

impl<'a> IndexedCrate<'a> {
    // Check the two tables as sets. The rustc DefIdMap iteration order
    // need not be the declaration order of the associated methods.
    fn concrete_method_ids(&self, owner: usize, at: usize, count: usize) -> Option<()> {
        let mut map = self.record("associated_types_for_impl_traits_in_trait_or_impl", owner)?;
        (map.leb()? == count).then_some(())?;
        let mut ids = BTreeSet::new();
        let mut methods = Read::new(self.data, at);
        for _ in 0..count { ids.insert(methods.leb()?).then_some(())?; }
        for _ in 0..count {
            (ids.remove(&map.local_def()?) && map.leb()? == 0).then_some(())?;
        }
        Some(())
    }

    fn record(&self, name: &str, index: usize) -> Option<Read<'a>> {
        let position = self.position(name, index)?;
        (0 < position && position < self.data.len()).then(|| Read::new(self.data, position))
    }

    fn type_name(&self, index: usize, parent: usize) -> Option<&'a str> {
        let mut key = self.record("def_keys", index)?;
        (key.byte()? == 1 && key.leb()? == parent && key.byte()? == 5).then_some(())?;
        let name = key.symbol()?;
        (valid_identifier(name) && key.leb()? == 0).then_some(name)
    }

    fn single_associated_item(&self, index: usize) -> Option<usize> {
        let (position, count) = self.array("associated_item_or_field_def_ids", index)?;
        (count == 1).then_some(())?;
        let child = Read::new(self.data, position).leb()?;
        (self.value::<1>("def_kind", child)? == [10]).then_some(child)
    }

    fn own_lifetime(&self, index: usize, parent: usize, parent_count: usize) -> Option<(usize, &'a str)> {
        let mut generics = self.record("generics_of", index)?;
        (generics.byte()? == 1 && generics.local_def()? == parent
            && generics.leb()? == parent_count && generics.leb()? == 1).then_some(())?;
        let name = generics.symbol()?;
        let parameter = generics.local_def()?;
        let slot = generics.leb()?;
        (slot == parent_count && generics.take(2)? == [0, 0]
            && generics.leb()? == 1 && generics.local_def()? == parameter
            && generics.leb()? == slot && generics.take(3)? == [u8::from(parent_count == 1), 0, 0]
            && self.value::<1>("def_kind", parameter)? == [23]).then_some(())?;
        Some((slot, name))
    }

    fn has_self_outlives(&self, index: usize, trait_index: usize, lifetime: (usize, &str)) -> Option<()> {
        let mut clauses = self.record("explicit_clauses_of", index)?;
        (clauses.byte()? == 1 && clauses.local_def()? == trait_index && clauses.leb()? == 1
            && clauses.leb()? == 0).then_some(())?;
        clauses.decode_abbreviated(|clause| {
            (clause.take(2)? == [0, 2]).then_some(())?; // Clause, TypeOutlives
            clause.self_type()?;
            clause.early_region(lifetime)
        })
    }

    fn shared_referent(&self, item: usize, lifetime: (usize, &str)) -> Option<crate::ProjectionReferent> {
        use crate::ProjectionReferent;
        self.record("type_of", item)?.decode_abbreviated(|ty| {
            // Ref, ReEarlyParam, actual associated assignment binder slot.
            (ty.byte()? == 12).then_some(())?;
            ty.early_region(lifetime)?;
            let referent = ty.decode_abbreviated(|referent| match referent.byte()? {
                0 => Some(ProjectionReferent::Bool),
                1 => Some(ProjectionReferent::Char),
                tag @ (2 | 3) => crate::IntegerType::from_metadata_tags(&[tag, referent.byte()?])
                    .map(ProjectionReferent::Integer),
                7 => Some(ProjectionReferent::Str),
                10 => referent.integer_type().map(ProjectionReferent::IntegerSlice),
                _ => None,
            })?;
            (ty.byte()? == 0).then_some(referent) // Mutability::Not
        })
    }

    fn size_bound(
        &self, clause: &mut Read<'_>, core: usize, expected: usize, projection: Option<(usize, (usize, &str))>,
    ) -> Option<()> {
        (clause.leb()? == 0).then_some(())?; // No late-bound variables in this clause.
        clause.decode_abbreviated(|clause| {
            // A plain positive Trait clause from authenticated core, with
            // exactly one type argument for Self.
            (clause.take(2)? == [0, 0] && clause.leb()? == core && clause.leb()? == expected && clause.take(2)? == [1, 1]).then_some(())?;
            if let Some((item, lifetime)) = projection {
                clause.decode_abbreviated(|ty| {
                    // Alias, IsRigid::No, Projection. The arguments are the
                    // trait's Self and the declaration's early lifetime.
                    (ty.take(3)? == [23, 1, 0] && ty.local_def()? == item && ty.take(2)? == [2, 1]).then_some(())?;
                    ty.self_type()?;
                    (ty.byte()? == 0).then_some(())?; // GenericArg::Lifetime
                    ty.early_region(lifetime)
                })?;
            } else {
                clause.self_type()?;
            }
            (clause.byte()? == 0).then_some(())?; // ClausePolarity::Positive
            Some(())
        })?;
        clause.skip_span()
    }

    fn unit_type(
        &self, r: &mut Read<'_>, receiver: usize, ctor: usize, name: &str,
    ) -> Option<()> {
        let repr = self.record("repr_options", receiver)?.take(13)?;
        (repr[..5] == [0; 5]).then_some(())?;
        r.decode_abbreviated(|ty| {
            (ty.byte()? == 5 && ty.local_def()? == receiver
                && ty.leb()? == 1 && ty.local_def()? == receiver
                && ty.take(2)? == [1, 1] && ty.local_def()? == ctor && ty.symbol()? == name
                && ty.take(7)? == [1, 0, 0, 0, 0, 12, 0] && ty.take(13)? == repr
                && ty.leb()? == 0).then_some(())
        })
    }
}

#[derive(Debug)]
pub struct ProjectionDefinitions<'a> {
    pub receiver: (&'a str, u64),
    pub family: (&'a str, u64),
    pub item: (&'a str, u64),
    pub referent: Option<crate::ProjectionReferent>,
    pub code_free: bool,
}

// Read the declaration, implementation and its result from the pinned
// metadata schema. These records have not yet been installed in a session.
fn read_projection_definitions<'a>(krate: &mut IndexedCrate<'a>, sdk: &Sdk) -> Option<ProjectionDefinitions<'a>> {
    let [sized, meta_sized] = sdk.core_size_traits?;
    let (traits, trait_count) = krate.traits;
    let (children, child_count) = krate.array("module_children_non_reexports", 0)?;
    (trait_count == 1 && (3..=65_538).contains(&child_count) && krate.trait_impls.1 <= 1
        && only_implicit_prelude_reexport(krate.data, krate.value("module_children_reexports", 0)?, "core")?
        && krate.array("ambig_module_children", 0)?.1 == 0
        && krate.array("attributes", 0)?.1 == 0).then_some(())?;
    let trait_index = Read::new(krate.data, traits).leb()?;
    let mut children = Read::new(krate.data, children);
    let (mut receiver, mut ctor, mut family) = (None, None, false);
    let mut indices = BTreeSet::new();
    let mut functions = Vec::new();
    let mut names = BTreeSet::new();
    for _ in 0..child_count {
        let index = children.leb()?;
        (index != 0 && indices.insert(index)).then_some(())?;
        match krate.value::<1>("def_kind", index)? {
            [12] => {
                if let Some(function) = read_scalar_function(krate, index)? {
                    names.insert(function.name).then_some(())?;
                    functions.push(function);
                }
                continue;
            }
            [2] if receiver.is_none() => receiver = Some(index),
            [37] if ctor.is_none() => ctor = Some(index),
            [6] if index == trait_index && !family => family = true,
            _ => return None,
        }
        (krate.record("visibility", index)?.byte()? == 0
            && krate.array("attributes", index)?.1 == 0).then_some(())?;
    }
    let (receiver, ctor) = (receiver?, ctor?);
    family.then_some(())?;
    let receiver_name = krate.type_name(receiver, 0)?;
    let mut variant = krate.record("variant_data", receiver)?;
    (variant.take(5)? == [0, 1, 0, 1, 1] && variant.leb()? == ctor && variant.byte()? == 0
        && krate.array("associated_item_or_field_def_ids", receiver)?.1 == 0
        && krate.record("generics_of", receiver)?.take(7)? == [0; 7]).then_some(())?;
    krate.unit_type(&mut krate.record("type_of", receiver)?, receiver, ctor, receiver_name)?;
    let mut definition = krate.record("trait_def", trait_index)?;
    // No marker/auto traits, specialization, implementation restrictions,
    // extra required items, forced dyn behavior or const/unsafe trait flags.
    (definition.local_def()? == trait_index && definition.take(15)? == [0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        .then_some(())?;
    let mut clauses = krate.record("explicit_clauses_of", trait_index)?;
    (clauses.take(2)? == [0, 1]).then_some(())?;
    krate.size_bound(&mut clauses, 1, meta_sized, None)?;
    for table in ["explicit_super_clauses_of", "explicit_implied_clauses_of"] {
        let (at, count) = krate.array(table, trait_index)?;
        (count == 1).then_some(())?;
        krate.size_bound(&mut Read::new(krate.data, at), 1, meta_sized, None)?;
    }
    let item = krate.single_associated_item(trait_index)?;
    (krate.record("assoc_container", item)?.byte()? == 0
        && krate.value::<1>("defaultness", item)? == [1]
        && krate.position("type_of", item)? == 0).then_some(())?;
    let lifetime = krate.own_lifetime(item, trait_index, 1)?;
    krate.has_self_outlives(item, trait_index, lifetime)?;
    for table in ["explicit_item_bounds", "explicit_item_self_bounds"] {
        let (at, count) = krate.array(table, item)?;
        (count == 1).then_some(())?;
        krate.size_bound(&mut Read::new(krate.data, at), 1, sized, Some((item, lifetime)))?;
    }

    let referent = if krate.trait_impls.1 == 0 {
        None
    } else {
        let mut impls = Read::new(krate.data, krate.trait_impls.0);
        (impls.local_def()? == trait_index).then_some(())?;
        let (position, count) = impls.array()?;
        (count == 1).then_some(())?;
        let implementation = Read::new(krate.data, position).leb()?;
        (krate.value::<1>("def_kind", implementation)? == [26]
            && krate.record("generics_of", implementation)?.take(7)? == [0; 7]
            && krate.record("explicit_clauses_of", implementation)?.take(2)? == [0; 2]).then_some(())?;
        let mut header = krate.record("impl_trait_header", implementation)?;
        (header.local_def()? == trait_index && header.take(2)? == [1, 1]).then_some(())?;
        krate.unit_type(&mut header, receiver, ctor, receiver_name)?;
        (header.take(3)? == [0, 1, 1]).then_some(())?; // Positive, safe, non-const impl.
        let assignment = krate.single_associated_item(implementation)?;
        let mut container = krate.record("assoc_container", assignment)?;
        (container.take(2)? == [2, 0] && container.local_def()? == item).then_some(())?;
        let lifetime = krate.own_lifetime(assignment, implementation, 0)?;
        let mut clauses = krate.record("explicit_clauses_of", assignment)?;
        (clauses.byte()? == 1 && clauses.local_def()? == implementation).then_some(())?;
        match clauses.leb()? {
            0 => {}
            1 => {
                (clauses.leb()? == 0).then_some(())?;
                clauses.decode_abbreviated(|clause| {
                    (clause.take(2)? == [0, 2]).then_some(())?;
                    krate.unit_type(clause, receiver, ctor, receiver_name)?;
                    clause.early_region(lifetime)
                })?;
                clauses.skip_span()?;
            }
            _ => return None,
        }
        Some(krate.shared_referent(assignment, lifetime)?)
    };
    let identity = |index, parent| Some((
        krate.type_name(index, parent)?,
        u64::from_le_bytes(krate.value("def_path_hashes", index)?),
    ));
    let projection = ProjectionDefinitions {
        receiver: identity(receiver, 0)?,
        family: identity(trait_index, 0)?,
        item: identity(item, trait_index)?,
        referent,
        code_free: child_count == 3,
    };
    krate.identity.functions = functions;
    Some(projection)
}

fn read_index<'a, 's>(
    bytes: &'a [u8], sdk: &'s Sdk, standard: Option<&'s Sdk>, link: bool,
) -> Option<(IndexedCrate<'a>, &'s Sdk)> {
    let file = bytes.strip_suffix(b"rust-end-file")?;
    (file.starts_with(schema::METADATA_HEADER)).then_some(())?;
    let mut prefix = Read::new(file, 8);
    let root = native_size(prefix.take(8)?)?;
    let unhashed = native_size(prefix.take(8)?)?;
    let svh = prefix.take(16)?.try_into().ok()?;
    (prefix.text()?.strip_prefix("rustc ")? == sdk.cfg_version && prefix.at < root && root < unhashed && unhashed < file.len())
        .then_some(())?;

    let mut unhashed_tail = Read::new(file, unhashed);
    let filename_suffix = unhashed_tail.text()?;
    let suffix_count = unhashed_tail.leb()?.checked_sub(1)?;
    (suffix_count <= 4096 && unhashed_tail.text()?.is_empty()).then_some(())?;
    let suffixes = (0..suffix_count).map(|_| unhashed_tail.text()).collect::<Option<Vec<_>>>()?;
    (unhashed_tail.at == file.len()).then_some(())?;

    let data = file.get(..unhashed)?;
    let mut r = Read::new(data, root);
    (r.byte()? == 0 && r.text()? == sdk.target.triple()).then_some(())?;
    let name = r.symbol()?;
    valid_identifier(name).then_some(())?;
    (r.take(2)? == [0, 0]).then_some(())?;
    let stable_id = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
    let requires_abort = match r.byte()? {
        0 => false,
        1 if r.byte()? == 1 => true,
        _ => return None,
    };
    // Unwind-in-drop default, edition 2024, no allocator or panic handler.
    (r.take(6)? == [0, 3, 0, 0, 0, 0] && r.array()?.1 == 0).then_some(())?;
    let (deps_position, dep_count) = r.array()?;
    // The provider owns its prelude. Cargo can mix std and no_std nodes
    // in one graph. Select the context from the first encoded dependency
    // before validating all hashes, roles, suffixes and missing lang items.
    (dep_count == suffix_count && dep_count != 0).then_some(())?;
    let sdk = if let Some(std) = standard && Read::new(data, deps_position).symbol()? == "std" {
        (std.standard && std.cfg_version == sdk.cfg_version).then_some(std)?
    } else {
        sdk
    };
    let sdk_dependencies = &sdk.dependencies;
    (link || dep_count == sdk_dependencies.len()).then_some(())?;
    let mut deps = Read::new(data, deps_position);
    let mut dependencies = Vec::new();
    let mut seen = BTreeSet::new();
    let mut matched = 0;
    for (index, filename_suffix) in suffixes.into_iter().enumerate() {
        let name = deps.symbol()?;
        let svh = deps.take(16)?.try_into().ok()?;
        (deps.byte()? == 0 && seen.insert(name)).then_some(())?;
        let (kind, is_private) = (deps.byte()?, deps.byte()?);
        let expected = if link { sdk_dependencies.iter().find(|dep| dep.name == name) }
            else { sdk_dependencies.get(index) };
        if let Some(expected) = expected {
            (expected.name == name && expected.hash == svh && expected.kind == kind
                && u8::from(expected.is_private) == is_private && expected.extra_filename == filename_suffix).then_some(())?;
            matched += 1;
        } else {
            (link && valid_identifier(name) && kind == 2 && is_private == 0).then_some(())?;
            dependencies.push(ScalarDependency { ordinal: index + 1, name, svh, filename_suffix });
        }
    }
    (matched == sdk_dependencies.len()).then_some(())?;
    let mut traits = (0, 0);
    let mut trait_impls = (0, 0);
    for field in &schema::ROOT_FIELDS[11..26] {
        let (at, len) = r.array()?;
        match *field {
            "lang_items_missing" if !sdk.standard => (len == 1 && data.get(at) == Some(&151)).then_some(())?,
            "traits" => traits = (at, len),
            "impls" => trait_impls = (at, len),
            _ => (len == 0).then_some(())?,
        }
    }
    (r.byte()? == 0).then_some(())?;
    let tables = schema::TABLE_FIELDS.iter().map(|name| Some((*name, Table::read(&mut r)?))).collect::<Option<BTreeMap<_, _>>>()?;
    // Empty visualizers, export overrides and generic export inventory.
    (r.array()?.1 == 0 && r.array()?.1 == 0 && r.array()?.1 == 0).then_some(())?;
    r.array()?; // A full link may have non-generic exports. Check reads declarations.
    (r.array()?.1 == 0).then_some(())?;
    for _ in 0..3 {
        Table::read(&mut r)?;
    } // Hygiene tables.
    r.lazy()?; // DefPathHash lookup map.
    Table::read(&mut r)?; // Source map.
    let (modifiers, count) = r.array()?;
    (count == 1 && Read::new(data, modifiers).take(3)? == [2, 0, 0xc1]).then_some(())?;
    let (mitigations, count) = r.array()?;
    (count == 2 && Read::new(data, mitigations).take(6)? == [0, 1, 0, 1, 0, 0]).then_some(())?;
    // No special runtime roles or specialization, symbol ABI is original V0.
    (r.take(8)? == [0, 0, 0, 0, 0, 0, 1, 0] && r.at == unhashed).then_some(())?;
    let identity = ScalarCrate { target: sdk.target, standard: sdk.standard, code_free: false, public_items: BTreeMap::new(), constants: Vec::new(), reexports: Vec::new(), imported_exports: Vec::new(), name, stable_id, svh, filename_suffix, requires_abort, functions: Vec::new(), aliases: Vec::new(), templates: Vec::new(), traits: Vec::new(), records: Vec::new(), dependencies };
    Some((IndexedCrate { identity, data, tables, traits, trait_impls }, sdk))
}

fn read_crate<'a>(bytes: &'a [u8], sdk: &Sdk, link: bool) -> Option<ScalarCrate<'a>> {
    let (index, sdk) = read_index(bytes, sdk, None, link)?;
    read_scalar_index(index, sdk)
}

/// Read an actual Cargo extern for an executable. The caller verifies any
/// archive against the returned interface and its required object inventory.
pub fn read_executable_crate<'a>(
    bytes: &'a [u8], sdk: &Sdk,
) -> Option<(ScalarCrate<'a>, Option<ProjectionDefinitions<'a>>)> {

    read_cargo_crate(bytes, sdk, None, true)
}

/// Decode a direct or transitive Cargo input once. Projection metadata
/// requires the executable consumer's additional trait bindings.
pub fn read_cargo_crate<'a>(
    bytes: &'a [u8], sdk: &Sdk, standard: Option<&Sdk>, executable: bool,
) -> Option<(ScalarCrate<'a>, Option<ProjectionDefinitions<'a>>)> {
    let (mut index, sdk) = read_index(bytes, sdk, standard, true)?;
    // Select by the declared associated inventory. Never retry an
    // invalid projection as an empty trait or discard impls on import.
    let projection = if index.traits.1 == 1 {
        let id = Read::new(index.data, index.traits.0).leb()?;
        let (at, count) = index.array("associated_item_or_field_def_ids", id)?;
        count == 1 && index.value::<1>("def_kind", Read::new(index.data, at).leb()?)? != [15]
    } else { false };
    if !projection {
        return Some((read_scalar_index(index, sdk)?, None));
    }
    (executable && !sdk.standard && index.identity.dependencies.is_empty()).then_some(())?;
    let projection = read_projection_definitions(&mut index, sdk)?;
    Some((index.identity, Some(projection)))
}

/// A constant belongs to its defining module even when reached via a
/// reexport. Validate the key, visibility, value and CTFE body together.
fn read_constant<'a>(
    krate: &IndexedCrate<'a>, index: usize, names: &mut BTreeSet<&'a str>,
    module: Option<(usize, &'a str, u64, bool)>,
) -> Option<Option<ScalarConstant<'a>>> {
    let (parent, owner) = module.map_or((0, krate.identity.stable_id), |m| (m.0, m.2));
    let mut key = krate.record("def_keys", index)?;
    (key.byte()? == 1 && key.leb()? == parent && key.byte()? == 6).then_some(())?;
    let name = key.symbol()?;
    let path_hash = crate::identity::function_path_hash(owner, name);
    let mut visibility = krate.record("visibility", index)?;
    let public = match visibility.byte()? {
        0 => true,
        1 if visibility.leb()? == parent => false,
        _ => return None,
    };
    (valid_identifier(name) && names.insert(name) && key.leb()? == 0
        && krate.value("def_path_hashes", index)? == path_hash.to_le_bytes()
        && krate.record("generics_of", index)?.take(7)? == [0; 7]
        && krate.record("explicit_clauses_of", index)?.take(2)? == [0; 2]).then_some(())?;
    read_doc_comments(krate, index)?;
    (krate.record("mir_const_qualif", index)?.take(4)? == [0; 4]).then_some(())?;
    let mut declared = krate.record("type_of", index)?;
    let array = declared.bytes.get(declared.at) == Some(&8);
    if array { declared.byte()?; }
    let ty = declared.scalar_type()?;
    let length = if array { Some(usize::try_from(declared.array_length()?).ok()?) } else { None };
    let bits = match read_initializer(krate, index, &[], ty, length)? {
        Initializer::Scalar(crate::ScalarBody::Expression(steps)) if !array => {
            let [crate::ScalarStep::Literal(kind, bits)] = steps.as_slice() else { return None; };
            (*kind == ty && ty.valid_bits(*bits)).then_some(())?;
            crate::ConstantBits::Scalar(*bits)
        }
        Initializer::Array(xs) if Some(xs.len()) == length => crate::ConstantBits::Array(xs.into()),
        _ => return None,
    };
    Some(public.then(|| ScalarConstant {
        module: module.map(|(_, name, hash, public)| (name, hash, public)),
        name, path_hash, ty, bits,
    }))
}

fn read_scalar_index<'a>(mut krate: IndexedCrate<'a>, sdk: &Sdk) -> Option<ScalarCrate<'a>> {
    let mut declared_traits = BTreeSet::new();
    let data = krate.data;
    let (children_at, child_count) = krate.array("module_children_non_reexports", 0)?;
    (child_count <= 65_535
        && krate.array("ambig_module_children", 0)?.1 == 0
        && krate.array("attributes", 0)?.1 == 0)
        .then_some(())?;
    let mut children = Read::new(data, children_at);
    let mut indices = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut functions = Vec::new();
    let mut records = Vec::new();
    let mut type_names = BTreeSet::new();
    let mut ordinals = BTreeMap::new();
    // Gather the original owner of every record before interpreting fields.
    // The target may follow its use, including in a sibling module.
    let mut declarations = Vec::new();
    let mut generic = Vec::new();
    let mut module_values = BTreeMap::new();
    let mut aliases = Vec::new();
    let mut alias_count = 0;
    let mut constructors = BTreeMap::new();
    let mut constants = Vec::new();
    let mut private_constants = 0;
    let mut public_targets = BTreeMap::new();
    let mut private_children = BTreeSet::new();
    let mut leaf_count = child_count;
    for _ in 0..child_count {
        let index = children.leb()?;
        (index != 0 && indices.len() < 65_535 && indices.insert(index)).then_some(())?;
        match krate.value::<1>("def_kind", index)? {
            [1] => {
                // Never flatten a file module into root bindings. The
                // module DefKey is the parent of every listed value.
                let mut key = krate.record("def_keys", index)?;
                (key.take(3)? == [1, 0, 5]).then_some(())?;
                let name = key.symbol()?;
                let hash = crate::identity::type_path_hash(krate.identity.stable_id, name);
                let mut visibility = krate.record("visibility", index)?;
                let public = match visibility.byte()? {
                    0 => true,
                    1 if visibility.leb()? == 0 => false,
                    _ => return None,
                };
                (valid_identifier(name) && type_names.insert(name) && key.leb()? == 0
                    && krate.value("def_path_hashes", index)? == hash.to_le_bytes()
                    && krate.array("attributes", index)?.1 == 0
                    && krate.array("ambig_module_children", index)?.1 == 0
                    && krate.array("module_children_reexports", index)?.1 == 0).then_some(())?;
                let (at, n) = krate.array("module_children_non_reexports", index)?;
                (n != 0 && n <= 65_535usize.checked_sub(indices.len())?).then_some(())?;
                let mut members = Read::new(data, at);
                let mut local_names = BTreeSet::new();
                for _ in 0..n {
                    let id = members.leb()?;
                    (id != 0 && indices.insert(id)).then_some(())?;
                    let module = Some((index, name, hash, public));
                    match krate.value::<1>("def_kind", id)? {
                        [2] | [3] | [4] => declarations.push((id, module)),
                        [36] | [37] => {
                            constructors.insert(id, index);
                            continue;
                        }
                        [12] => {
                            let mut generics = krate.record("generics_of", id)?;
                            if generics.take(2)? == [0, 0] && generics.leb()? != 0 {
                                generic.push((id, module));
                            } else if let Some(function) = read_callable(&krate, id, None, module)? {
                                local_names.insert(function.name).then_some(())?;
                                public_targets.insert(id, (PublicKind::Function, function.path_hash));
                                functions.push(function);
                            } else { continue; }
                        }
                        [13] => {
                            let Some(c) = read_constant(&krate, id, &mut local_names, module)? else {
                                private_constants += 1;
                                continue;
                            };
                            public_targets.insert(id, (PublicKind::Constant, c.path_hash));
                            constants.push(c);
                        }
                        _ => return None,
                    }
                    if !public { private_children.insert(id); }
                }
                module_values.insert(index, local_names);
                // Count actual leaves when deciding whether an archive can
                // be code-free. A namespace is neither code nor a data item.
                leaf_count = leaf_count.checked_add(n - 1)?;
            }
            [13] => {
                if let Some(c) = read_constant(&krate, index, &mut names, None)? {
                    public_targets.insert(index, (PublicKind::Constant, c.path_hash));
                    constants.push(c);
                } else {
                    private_constants += 1;
                }
            }
            [7] => {
                let name = krate.type_name(index, 0)?;
                let hash = crate::identity::type_path_hash(krate.identity.stable_id, name);
                (valid_identifier(name) && type_names.insert(name)
                    && krate.value("def_path_hashes", index)? == hash.to_le_bytes()
                    && krate.record("generics_of", index)?.take(7)? == [0; 7]
                    && krate.record("explicit_clauses_of", index)?.take(2)? == [0, 0]
                    && krate.value::<1>("type_alias_is_checked", index)? == [0]).then_some(())?;
                read_doc_comments(&krate, index)?;
                let ty = krate.record("type_of", index)?.scalar_type()?;
                let mut visibility = krate.record("visibility", index)?;
                match visibility.byte()? {
                    0 => {
                        public_targets.insert(index, (PublicKind::Alias, hash));
                        aliases.push((name, hash, ty));
                    }
                    1 if visibility.leb()? == 0 => {}
                    _ => return None,
                }
                alias_count += 1;
            }
            [12] => {
                let mut generics = krate.record("generics_of", index)?;
                if generics.take(2)? == [0, 0] && generics.leb()? != 0 {
                    generic.push((index, None));
                } else if let Some(function) = read_scalar_function(&krate, index)? {
                    public_targets.insert(index, (PublicKind::Function, function.path_hash));
                    names.insert(function.name).then_some(())?;
                    functions.push(function);
                }
            }
            [6] => { declared_traits.insert(index); }
            [2] | [3] | [4] => declarations.push((index, None)),
            [36] | [37] => { constructors.insert(index, 0); }
            _ => return None,
        }
    }
    leaf_count = leaf_count.checked_sub(constructors.len())?;
    let slots = declarations.iter().enumerate().map(|(slot, &(index, module))|
        (index, (slot as u32, module.map_or(0, |m| m.0)))).collect();
    let mut fields = FieldReader { krate: &krate, slots, remaining: crate::MAX_FIELD_NODES };
    let mut member_types = BTreeSet::new();
    let mut templates = Vec::new();
    for (index, module) in declarations {
        let record = read_record(&krate, index, &mut indices, &mut ordinals, sdk, &mut fields, module, &mut constructors, &mut templates)?;
        if let Some((parent, ..)) = module {
            member_types.insert((parent, record.name)).then_some(())?;
        } else {
            type_names.insert(record.name).then_some(())?;
        }
        let kind = if record.variants.is_some() { PublicKind::Enum } else { PublicKind::Record };
        public_targets.insert(index, (kind, record.path_hash));
        records.push(record);
    }
    constructors.is_empty().then_some(())?;
    let traits = read_traits(&mut fields, &records, sdk, declared_traits, &mut type_names, &mut indices, &mut ordinals)?;
    let associated_count = templates.len();
    if !generic.is_empty() || associated_count != 0 {
        let shapes = records.iter().map(|r| (r.parameters.len(), (r.variants.is_none() && r.layout != crate::RecordLayout::CUnion).then(||
            r.fields.iter().map(|f| &f.1).collect()))).collect::<Vec<_>>();
        for (index, module) in generic {
            let t = read_transfer(&krate, index, &mut indices, sdk, &mut fields, module, None)?;
            let scope = match module {
                Some((parent, ..)) => module_values.get_mut(&parent)?,
                None => &mut names,
            };
            scope.insert(t.name).then_some(())?;
            public_targets.insert(index, (PublicKind::Function, t.path_hash));
            templates.push(t);
        }
        for t in &templates {
            crate::valid_transfer(t.projected, t.parameters.len(), &t.inputs.iter().collect::<Vec<_>>(),
                &t.output, &t.moves, &shapes).then_some(())?;
        }
    }
    krate.identity.templates = templates;
    // Private code alone cannot be inferred to have an empty link inventory.
    krate.identity.aliases = aliases;
    krate.identity.traits = traits;
    let data_items = krate.identity.traits.len() + alias_count + (krate.identity.templates.len() - associated_count) + records.len() + constants.len() + private_constants;
    let reexports = krate.value("module_children_reexports", 0)?;
    let prelude = if sdk.standard { "std" } else { "core" };
    if only_implicit_prelude_reexport(data, reexports, prelude) != Some(true) {
        let (offset, count) = read_interleaved(reexports)?;
        (1..=65_535).contains(&count).then_some(())?;
        let mut child = Read::new(data, offset);
        for ordinal in 0..count {
            let alias = child.symbol()?;
            valid_identifier(alias).then_some(())?;
            // The encoder has already emitted the use's identifier span.
            let tag = child.byte()?;
            let width = usize::from(tag >> 3);
            (tag & 3 == 3 && (1..=8).contains(&width)).then_some(())?;
            child.take(width)?;
            (child.byte()? == 0).then_some(())?; // Res::Def
            let kind = PublicKind::decode(child.byte()?)?;
            let origin = child.leb()?;
            let target = child.leb()?;
            let expected = if origin == 0 {
                let &(expected, hash) = public_targets.get(&target)?;
                private_children.remove(&target);
                krate.identity.reexports.push((alias, hash));
                expected
            } else {
                let dep = krate.identity.dependencies.iter().position(|d| d.ordinal == origin)?;
                (target != 0).then_some(())?;
                krate.identity.imported_exports.push((alias, dep, target, kind));
                kind
            };
            let namespace = if matches!(expected, PublicKind::Record | PublicKind::Enum | PublicKind::Alias) { &mut type_names } else { &mut names };
            namespace.insert(alias).then_some(())?;
            // Foreign kinds and indices must still join the exact owning node.
            (kind == expected && child.take(3)? == [0, 1, 0]).then_some(())?;
            let usage = child.local_def()?;
            let mut key = krate.record("def_keys", usage)?;
            let path = crate::identity::use_path_hash(krate.identity.stable_id, ordinal as u32);
            (indices.insert(usage) && krate.value::<1>("def_kind", usage)? == [18]
                && krate.record("visibility", usage)?.byte()? == 0
                && key.take(3)? == [1, 0, 3] && key.leb()? == ordinal
                && krate.value("def_path_hashes", usage)? == path.to_le_bytes()).then_some(())?;
        }
    }
    (child_count > 0 || !krate.identity.imported_exports.is_empty()).then_some(())?;
    // Every publicly visible item in an admitted private module must
    // have been accounted for. Never expose a raw module child at root.
    private_children.is_empty().then_some(())?;
    krate.identity.public_items = public_targets;
    krate.identity.constants = constants;
    (data_items == 0 || !functions.is_empty() || data_items == leaf_count).then_some(())?;
    if ordinals.values().any(|set| set.iter().copied().ne(0..set.len() as u32)) { return None; }
    crate::valid_fields(&records.iter().map(|record| (
        record.parameters.len(), record.fields.iter().map(|(_, ty, _)| ty)
            .chain(record.variants.iter().flatten().flat_map(|v| v.fields.iter().map(|(_, ty)| ty))).collect(),
    )).collect::<Vec<_>>()).then_some(())?;
    krate.identity.code_free = data_items == leaf_count && records.iter().all(|r| r.methods.is_empty())
        && krate.identity.traits.iter().all(|t| t.implementations.is_empty() || t.methods.is_empty());
    krate.identity.records = records;
    krate.identity.functions = functions;
    Some(krate.identity)
}

/// Validate the declaration, parameter map, size bounds and representation
/// as a single inventory. The completed graph must justify covariance.
fn type_parameters<'a>(
    krate: &IndexedCrate<'a>, index: usize, hash: u64, indices: &mut BTreeSet<usize>, sdk: &Sdk, record: bool, implementation: Option<usize>,
    parent: &[&'a str],
) -> Option<Vec<&'a str>> {
    let mut gen_info = krate.record("generics_of", index)?;
    let mut clauses = krate.record("explicit_clauses_of", index)?;
    for r in [&mut gen_info, &mut clauses] {
        (r.byte()? == u8::from(implementation.is_some())).then_some(())?;
        if let Some(id) = implementation { (r.local_def()? == id).then_some(())?; }
    }
    (gen_info.leb()? == parent.len()).then_some(())?;
    let count = gen_info.leb()?;
    (count.checked_add(parent.len())? <= 16 && clauses.leb()? == count && indices.len().checked_add(count)? <= 65_535).then_some(())?;
    let mut params = parent.to_vec();
    let mut ids = Vec::new();
    for slot in parent.len()..parent.len() + count {
        let name = gen_info.symbol()?;
        let id = gen_info.local_def()?;
        (id != 0 && indices.insert(id) && !params.contains(&name)
            && gen_info.leb()? == slot && gen_info.take(4)? == [0, 1, 0, 0]
            && krate.value::<1>("def_kind", id)? == [11] && krate.type_name(id, index)? == name
            && krate.value("def_path_hashes", id)? == crate::identity::type_path_hash(hash, name).to_le_bytes()
            && krate.array("attributes", id)?.1 == 0
            && krate.record("object_lifetime_default", id)?.byte()? == 0).then_some(())?;
        let sized = sdk.core_size_traits?[0];
        (clauses.leb()? == 0).then_some(())?;
        clauses.decode_abbreviated(|bound| {
            (bound.take(2)? == [0, 0] && bound.leb()? == sdk.core_ordinal()? && bound.leb()? == sized && bound.take(2)? == [1, 1]).then_some(())?;
            bound.parameter(slot, name)?;
            (bound.byte()? == 0).then_some(())
        })?;
        clauses.skip_span()?;
        ids.push(id);
        params.push(name);
    }
    (gen_info.leb()? == count).then_some(())?;
    for (slot, id) in ids.into_iter().enumerate() {
        (gen_info.local_def()? == id && gen_info.leb()? == parent.len() + slot).then_some(())?;
    }
    (gen_info.take(3)? == [0; 3]).then_some(())?;
    if !record {
        let (at, n) = krate.array("variances_of", index)?;
        (n == params.len() && (n != 0 || krate.value::<1>("def_kind", index)? == [25]) && Read::new(krate.data, at).take(n)?.iter().all(|&v| v == 2)).then_some(())?;
    } else if count != 0 {
        let (at, n) = krate.array("variances_of", index)?;
        let mut repr = krate.record("params_in_repr", index)?;
        (n == count && Read::new(krate.data, at).take(n)?.iter().all(|&v| v == 0)
            && repr.leb()? == n && repr.leb()? == 1 && repr.leb()? == (1 << n) - 1).then_some(())?;
    }
    Some(params)
}

// A field may name a later record. Validate its inline ADT against
// that definition's tables, then decode arguments in the *outer* scope.
// Count expanded nodes so abbreviations cannot cause unbounded expansion.
fn read_traits<'a>(
    fields: &mut FieldReader<'_, 'a>, records: &[RecordDefinition<'_>], sdk: &Sdk, mut declarations: BTreeSet<usize>,
    names: &mut BTreeSet<&'a str>, indices: &mut BTreeSet<usize>,
    ordinals: &mut BTreeMap<usize, BTreeSet<u32>>,
) -> Option<Vec<TraitDefinition<'a>>> {
    let krate = fields.krate;
    (krate.traits.1 == declarations.len() && krate.trait_impls.1 <= declarations.len()).then_some(())?;
    if declarations.is_empty() { return Some(Vec::new()); }
    let core = sdk.core_ordinal()?;
    let meta = sdk.core_size_traits?[1];
    let mut items = Read::new(krate.data, krate.traits.0);
    let mut traits = Vec::new();
    let mut by_id = BTreeMap::new();
    let mut requirements = BTreeMap::new();
    for _ in 0..krate.traits.1 {
        let id = items.leb()?;
        let name = krate.type_name(id, 0)?;
        let path_hash = crate::identity::type_path_hash(krate.identity.stable_id, name);
        let mut generics = krate.record("generics_of", id)?;
        let mut header = krate.record("trait_def", id)?;
        (declarations.remove(&id) && names.insert(name)
            && krate.value("def_path_hashes", id)? == path_hash.to_le_bytes()
            && krate.record("visibility", id)?.byte()? == 0 && krate.array("attributes", id)?.1 == 0
            && generics.take(3)? == [0, 0, 1] && generics.symbol()? == "Self"
            && generics.local_def()? == id && generics.take(6)? == [0, 0, 1, 0, 0, 1]
            && generics.local_def()? == id && generics.take(4)? == [0, 1, 0, 0]
            && header.local_def()? == id && header.take(15)? == [0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            && krate.record("object_lifetime_default", id)?.byte()? == 0).then_some(())?;
        let mut clauses = krate.record("explicit_clauses_of", id)?;
        (clauses.take(2)? == [0, 1]).then_some(())?;
        krate.size_bound(&mut clauses, core, meta, None)?;
        for table in ["explicit_super_clauses_of", "explicit_implied_clauses_of"] {
            let (at, count) = krate.array(table, id)?;
            (count == 1).then_some(())?;
            krate.size_bound(&mut Read::new(krate.data, at), core, meta, None)?;
        }
        let (at, count) = krate.array("associated_item_or_field_def_ids", id)?;
        (indices.len().checked_add(count)? <= 65_535).then_some(())?;
        krate.concrete_method_ids(id, at, count)?;
        let mut slots = Read::new(krate.data, at);
        let (at, children) = krate.array("module_children_non_reexports", id)?;
        (children == count).then_some(())?;
        let mut visible = Read::new(krate.data, at);
        let mut methods = Vec::with_capacity(count);
        let mut method_names = BTreeSet::new();
        for _ in 0..count {
            let method = slots.leb()?;
            (visible.leb()? == method).then_some(())?;
            let mut key = krate.record("def_keys", method)?;
            (method != 0 && indices.insert(method) && krate.value::<1>("def_kind", method)? == [15]
                && key.byte()? == 1 && key.leb()? == id && key.byte()? == 6).then_some(())?;
            let name = key.symbol()?;
            let hash = crate::identity::function_path_hash(path_hash, name);
            let mut generics = krate.record("generics_of", method)?;
            let mut clauses = krate.record("explicit_clauses_of", method)?;
            let mut sig = krate.record("fn_sig", method)?;
            let mut item = krate.record("type_of", method)?;
            let (variance, n) = krate.array("variances_of", method)?;
            (n == 1 && Read::new(krate.data, variance).byte()? == 2).then_some(())?;
            let (args, arity) = krate.array("fn_arg_idents", method)?;
            let mut names = Read::new(krate.data, args);
            (valid_identifier(name) && method_names.insert(name) && key.leb()? == 0
                && krate.value("def_path_hashes", method)? == hash.to_le_bytes()
                && krate.record("visibility", method)?.byte()? == 0
                && krate.record("assoc_container", method)?.byte()? == 0
                && krate.value::<1>("defaultness", method)? == [1]
                && krate.value::<1>("constness", method)? == [1]
                && krate.array("attributes", method)?.1 == 0
                && generics.byte()? == 1 && generics.local_def()? == id
                && generics.take(5)? == [1, 0, 0, 1, 0]
                && clauses.byte()? == 1 && clauses.local_def()? == id && clauses.byte()? == 0
                && arity == 1 && names.byte()? == 1 && names.symbol()? == "self"
                && item.byte()? == 13 && item.local_def()? == method).then_some(())?;
            let binders = sig.leb()?;
            (binders <= 1 && generics.byte()? as usize == binders && item.leb()? == binders).then_some(())?;
            if binders != 0 { (sig.take(2)? == [1, 0] && item.take(2)? == [1, 0]).then_some(())?; }
            (item.take(2)? == [1, 1] && sig.leb()? == 2).then_some(())?;
            item.parameter(0, "Self")?;
            if binders != 0 { (sig.take(6)? == [12, 1, 0, 0, 0, 0]).then_some(())?; }
            sig.parameter(0, "Self")?;
            let input = if binders == 0 { crate::InputType::Value(()) } else {
                let mutable = match sig.byte()? { 0 => false, 1 => true, _ => return None };
                crate::InputType::Borrow { referent: (), mutable }
            };
            let result = sig.scalar_type()?;
            (sig.take(2)? == [66, 255]).then_some(())?;
            requirements.insert(method, (id, name, input.clone(), result));
            methods.push((name, hash, input, result));
        }
        by_id.insert(id, traits.len());
        traits.push(TraitDefinition { name, path_hash, methods, implementations: Vec::new() });
    }
    let mut groups = Read::new(krate.data, krate.trait_impls.0);
    for _ in 0..krate.trait_impls.1 {
        let id = groups.local_def()?;
        let t = traits.get_mut(by_id.remove(&id)?)?;
        let (at, count) = groups.array()?;
        (count != 0 && indices.len().checked_add(count)? <= 65_535).then_some(())?;
        let mut impls = Read::new(krate.data, at);
        let mut owners = BTreeSet::new();
        for _ in 0..count {
            let index = impls.leb()?;
            use crate::{FieldType, TraitSubject};
            (impls.byte()? == 1).then_some(())?;
            let (subject, ty) = match *impls.bytes.get(impls.at)? {
                5 => {
                    impls.byte()?;
                    let owner = impls.local_def()?;
                    let &(slot, parent) = fields.slots.get(&owner)?;
                    (parent == 0 && records.get(slot as usize)?.parameters.is_empty()
                        && krate.value::<1>("def_kind", owner)? == [2]).then_some(())?;
                    (TraitSubject::Record(slot), FieldType::Record(slot, Vec::new()))
                }
                0..=3 => {
                    let kind = impls.scalar_type()?;
                    (TraitSubject::Scalar(kind), FieldType::Scalar(kind))
                }
                _ => return None,
            };
            let mut key = krate.record("def_keys", index)?;
            (key.take(3)? == [1, 0, 1]).then_some(())?;
            let ordinal = u32::try_from(key.leb()?).ok()?;
            let hash = crate::identity::impl_path_hash(krate.identity.stable_id, ordinal);
            let mut header = krate.record("impl_trait_header", index)?;
            (owners.insert(subject)
                && index != 0 && indices.insert(index) && ordinals.entry(0).or_default().insert(ordinal)
                && krate.value::<1>("def_kind", index)? == [26]
                && krate.value("def_path_hashes", index)? == hash.to_le_bytes()
                && krate.array("attributes", index)?.1 == 0
                && krate.record("generics_of", index)?.take(7)? == [0; 7]
                && krate.record("explicit_clauses_of", index)?.take(2)? == [0, 0]
                && fields.read(&mut krate.record("type_of", index)?, &[], 0)? == ty
                && header.local_def()? == id && header.take(2)? == [1, 1]
                && fields.read(&mut header, &[], 0)? == ty && header.take(3)? == [0, 1, 1]).then_some(())?;
            let (at, count) = krate.array("associated_item_or_field_def_ids", index)?;
            (count == t.methods.len() && indices.len().checked_add(count)? <= 65_535).then_some(())?;
            krate.concrete_method_ids(index, at, count)?;
            let mut members = Read::new(krate.data, at);
            let mut methods = Vec::with_capacity(count);
            let mut seen = BTreeSet::new();
            for _ in 0..count {
                let method = members.leb()?;
                let mut container = krate.record("assoc_container", method)?;
                (method != 0 && indices.insert(method) && krate.value::<1>("def_kind", method)? == [15]
                    && container.take(2)? == [2, 0]).then_some(())?;
                let &(family, name, ref input, result) = requirements.get(&container.local_def()?)?;
                (id == family && seen.insert(name)).then_some(())?;
                let scalar = match subject {
                    TraitSubject::Record(slot) => {
                        let [(_, FieldType::Scalar(kind), _)] = records[slot as usize].fields.as_slice() else { return None; };
                        *kind
                    }
                    TraitSubject::Scalar(kind) => kind,
                };
                let mut receiver = |r: &mut Read<'a>| (fields.read(r, &[], 0)? == ty).then_some(());
                let function = read_callable(krate, method, Some((index, ordinal, scalar, &mut receiver)), None)??;
                (function.name == name && function.parameters.as_slice() == [input.map(|_| scalar)]
                    && function.result == result).then_some(())?;
                methods.push(function);
            }
            t.implementations.push(TraitImplementation { path_hash: hash, subject, methods });
        }
    }
    Some(traits)
}

struct FieldReader<'k, 'a> {
    krate: &'k IndexedCrate<'a>,
    slots: BTreeMap<usize, (u32, usize)>,
    remaining: usize,
}

impl<'a> FieldReader<'_, 'a> {
    fn read(&mut self, value: &mut Read<'a>, parameters: &[&str], depth: usize) -> Option<crate::FieldType> {
        use crate::FieldType;
        if depth > crate::MAX_FIELD_DEPTH { return None; }
        self.remaining = self.remaining.checked_sub(1)?;
        let start = value.at;
        value.decode_abbreviated(|ty| {
            let direct = ty.at;
            let result = match *ty.bytes.get(ty.at)? {
                24 => {
                    ty.byte()?;
                    let slot = ty.leb()?;
                    (ty.symbol()? == *parameters.get(slot)?).then_some(())?;
                    FieldType::Parameter(slot as u32)
                }
                5 => {
                    ty.byte()?;
                    let target = ty.local_def()?;
                    let &(slot, parent) = self.slots.get(&target)?;
                    let krate = self.krate;
                    if krate.value::<1>("def_kind", target)? == [4] {
                        read_enum_type(krate, target, ty)?;
                    } else {
                        let (pos, count) = krate.array("associated_item_or_field_def_ids", target)?;
                        let ctor = struct_ctor(krate, target)?;
                        (count <= 65_535 && ty.leb()? == 1 && ty.local_def()? == target
                            && inline_ctor(ty, ctor)? && ty.symbol()? == krate.type_name(target, parent)?
                            && ty.take(2)? == [1, 0] && ty.leb()? == count).then_some(())?;
                        let mut ids = Read::new(krate.data, pos);
                        for _ in 0..count {
                            let field = ids.leb()?;
                            let mut key = krate.record("def_keys", field)?;
                            (key.byte()? == 1 && key.leb()? == target && key.byte()? == 6
                                && ty.local_def()? == field && ty.symbol()? == key.symbol()?).then_some(())?;
                            ty.field_access(krate, field, parent)?;
                        }
                        let flags = if krate.value::<1>("def_kind", target)? == [3] { 2 }
                            else if ctor.is_some() { 12 } else { 4 };
                        (ty.take(4)? == [0, 0, flags, 0]
                            && ty.take(13)? == krate.record("repr_options", target)?.take(13)?).then_some(())?;
                    }
                    let arity = ty.leb()?;
                    (arity <= 16).then_some(())?;
                    let mut args = Vec::with_capacity(arity);
                    for _ in 0..arity {
                        (ty.byte()? == 1).then_some(())?;
                        args.push(self.read(ty, parameters, depth + 1)?);
                    }
                    FieldType::Record(slot, args)
                }
                8 => {
                    ty.byte()?;
                    let element = self.read(ty, parameters, depth + 1)?;
                    FieldType::Array(alloc::boxed::Box::new(element), ty.array_length()?)
                }
                22 => {
                    ty.byte()?;
                    let count = ty.leb()?;
                    (count <= self.remaining).then_some(())?;
                    let mut items = Vec::new();
                    for _ in 0..count { items.push(self.read(ty, parameters, depth + 1)?); }
                    FieldType::Tuple(items)
                }
                _ => FieldType::Scalar(ty.scalar_type()?),
            };
            (direct == start || ty.at <= start).then_some(result)
        })
    }
}

/// Check the inline AdtDef at each use against the declaration's children.
/// The caller has already read TyKind::Adt and the owning DefId.
fn read_enum_type(krate: &IndexedCrate<'_>, index: usize, ty: &mut Read<'_>) -> Option<()> {
    let (at, count) = krate.array("module_children_non_reexports", index)?;
    let n = ty.leb()?;
    (count <= 65_535 && n <= count && count <= 2 * n).then_some(())?;
    let mut ids = Read::new(krate.data, at);
    let mut left = count;
    let mut remaining = 65_535usize;
    for slot in 0..n {
        let variant = ids.leb()?;
        let ctor = variant_ctor(krate, variant, slot)?;
        left = left.checked_sub(1 + usize::from(ctor.is_some()))?;
        if let Some((_, id)) = ctor { (ids.leb()? == id).then_some(())?; }
        let (pos, len) = krate.array("associated_item_or_field_def_ids", variant)?;
        remaining = remaining.checked_sub(len)?;
        (ty.local_def()? == variant && inline_ctor(ty, ctor)?
            && ty.symbol()? == krate.type_name(variant, index)? && ty.byte()? == 1
            && ty.leb()? == slot && ty.leb()? == len).then_some(())?;
        let mut fields = Read::new(krate.data, pos);
        for _ in 0..len {
            let field = fields.leb()?;
            let mut key = krate.record("def_keys", field)?;
            (key.byte()? == 1 && key.leb()? == variant && key.byte()? == 6
                && ty.local_def()? == field && ty.symbol()? == key.symbol()? && key.leb()? == 0
                && ty.field_access(krate, field, variant)?).then_some(())?;
        }
        (ty.take(2)? == [0, 0]).then_some(())?;
    }
    (left == 0 && ty.take(2)? == [1, 0] && ty.take(13)? == krate.record("repr_options", index)?.take(13)?).then_some(())
}

fn enum_members<'a>(
    krate: &IndexedCrate<'a>, index: usize, indices: &mut BTreeSet<usize>, hash: u64,
    reader: &mut FieldReader<'_, 'a>, parameters: &[&str],
) -> Option<Vec<crate::VariantDefinition<&'a str>>> {
    let (at, count) = krate.array("module_children_non_reexports", index)?;
    (indices.len().checked_add(count)? <= 65_535).then_some(())?;
    let mut ids = Read::new(krate.data, at);
    let mut variants = Vec::new();
    let mut names = BTreeSet::new();
    let ty = krate.position("type_of", index)?;
    krate.record("type_of", index)?.decode_abbreviated(|value| {
        (value.byte()? == 5 && value.local_def()? == index).then_some(())?;
        read_enum_type(krate, index, value)?;
        (value.leb()? == parameters.len()).then_some(())?;
        for (i, &name) in parameters.iter().enumerate() {
            (value.byte()? == 1).then_some(())?;
            value.parameter(i, name)?;
        }
        Some(())
    })?;
    let mut left = count;
    while left != 0 {
        let slot = variants.len();
        let variant = ids.leb()?;
        let ctor = variant_ctor(krate, variant, slot)?;
        left = left.checked_sub(1 + usize::from(ctor.is_some()))?;
        let name = krate.type_name(variant, index)?;
        let path = crate::identity::type_path_hash(hash, name);
        (names.insert(name) && krate.position("type_of", variant)? == ty).then_some(())?;
        read_doc_comments(krate, variant)?;
        let child = ctor.map(|(kind, id)| (id, 38 + kind as u8, crate::identity::unit_constructor_hash(path)));
        for (id, kind, expected) in core::iter::once((variant, 5, path)).chain(child) {
            (id != 0 && indices.insert(id) && krate.value::<1>("def_kind", id)? == [kind]
                && krate.position("def_ident_span", id)? != 0 && krate.position("def_span", id)? != 0
                && krate.value("def_path_hashes", id)? == expected.to_le_bytes()
                && krate.record("visibility", id)?.byte()? == 0).then_some(())?;
            let mut generics = krate.record("generics_of", id)?;
            let mut clauses = krate.record("explicit_clauses_of", id)?;
            if parameters.is_empty() {
                (generics.take(7)? == [0; 7] && clauses.take(2)? == [0; 2]).then_some(())?;
            } else {
                (generics.byte()? == 1 && generics.local_def()? == index && generics.leb()? == parameters.len()
                    && generics.take(5)? == [0; 5] && clauses.byte()? == 1 && clauses.local_def()? == index
                    && clauses.byte()? == 0).then_some(())?;
            }
        }
        let (pos, len) = krate.array("associated_item_or_field_def_ids", variant)?;
        (indices.len().checked_add(len)? <= 65_535).then_some(())?;
        let mut children = Read::new(krate.data, pos);
        let mut fields = Vec::with_capacity(len);
        let mut keys = BTreeSet::new();
        for i in 0..len {
            let field = children.leb()?;
            (field != 0 && indices.insert(field) && krate.value::<1>("def_kind", field)? == [22]).then_some(())?;
            let mut key = krate.record("def_keys", field)?;
            (key.byte()? == 1 && key.leb()? == variant && key.byte()? == 6).then_some(())?;
            let label = key.symbol()?;
            let named = match ctor {
                Some((crate::StructCtor::Tuple, _)) => label == alloc::format!("{i}"),
                Some((crate::StructCtor::Unit, _)) => false,
                None => valid_identifier(label),
            };
            let mut generics = krate.record("generics_of", field)?;
            let mut clauses = krate.record("explicit_clauses_of", field)?;
            (named && keys.insert(label) && key.leb()? == 0
                && krate.value("def_path_hashes", field)? == crate::identity::function_path_hash(path, label).to_le_bytes()
                && krate.value::<1>("safety", field)? == [1]
                && krate.record("mut_restriction", field)?.byte()? == 0 && krate.position("default_fields", field)? == 0
                && generics.byte()? == 1 && generics.local_def()? == index && generics.leb()? == parameters.len() && generics.take(5)? == [0; 5]
                && clauses.byte()? == 1 && clauses.local_def()? == index && clauses.leb()? == 0).then_some(())?;
            read_doc_comments(krate, field)?;
            fields.push((label, reader.read(&mut krate.record("type_of", field)?, parameters, 0)?));
        }
        if let Some((kind, id)) = ctor {
            let mut key = krate.record("def_keys", id)?;
            (ids.leb()? == id && key.byte()? == 1 && key.leb()? == variant && key.take(2)? == [11, 0]
                && krate.array("attributes", id)?.1 == 0).then_some(())?;
            if kind == crate::StructCtor::Unit {
                (len == 0 && krate.position("type_of", id)? == ty).then_some(())?;
            } else {
                (krate.position("fn_sig", id)? == krate.position("fn_sig", variant)?
                    && krate.value::<1>("constness", id)? == [0]
                    && krate.record("promoted_mir", id)?.leb()? == 0).then_some(())?;
                let (args, output, _, moves) = read_move_body(krate, id, parameters, reader, Some(slot))?;
                (args.iter().eq(fields.iter().map(|f| &f.1)) && moves.into_iter().eq(0..len as u32)
                    && matches!(output, crate::FieldType::Record(owner, ref vars) if owner == reader.slots.get(&index)?.0
                        && vars.iter().cloned().eq((0..parameters.len() as u32).map(crate::FieldType::Parameter)))).then_some(())?;
            }
        }
        variants.push(crate::VariantDefinition { name, fields, constructor: ctor.map(|c| c.0) });
    }
    Some(variants)
}

/// The variant query and each inline AdtDef must agree on constructor kind and owner.
fn struct_ctor(krate: &IndexedCrate<'_>, index: usize) -> Option<Option<(crate::StructCtor, usize)>> {
    variant_ctor(krate, index, 0)
}

fn variant_ctor(krate: &IndexedCrate<'_>, index: usize, slot: usize) -> Option<Option<(crate::StructCtor, usize)>> {
    let mut variant = krate.record("variant_data", index)?;
    (variant.leb()? == slot && variant.byte()? == 1 && variant.leb()? == slot).then_some(())?;
    let ctor = match variant.byte()? {
        0 => None,
        1 => {
            let kind = match variant.byte()? {
                0 => crate::StructCtor::Tuple,
                1 => crate::StructCtor::Unit,
                _ => return None,
            };
            Some((kind, variant.leb()?))
        }
        _ => return None,
    };
    (variant.byte()? == 0).then_some(ctor)
}

fn inline_ctor(ty: &mut Read<'_>, expected: Option<(crate::StructCtor, usize)>) -> Option<bool> {
    Some(match expected {
        None => ty.byte()? == 0,
        Some((kind, id)) => ty.take(2)? == [1, kind as u8] && ty.local_def()? == id,
    })
}

/// Require both the inline AdtDef and the field queries to describe the
/// same safe, public, default-repr record. A different Rust type with a
/// similar size or a different owner must never satisfy a field lookup.
fn read_record<'a>(
    krate: &IndexedCrate<'a>, index: usize, indices: &mut BTreeSet<usize>, ordinals: &mut BTreeMap<usize, BTreeSet<u32>>, sdk: &Sdk,
    reader: &mut FieldReader<'_, 'a>, module: Option<(usize, &'a str, u64, bool)>,
    constructors: &mut BTreeMap<usize, usize>, templates: &mut Vec<TransferDefinition<'a>>,
) -> Option<RecordDefinition<'a>> {
    let root = krate.identity.stable_id;
    let (parent, owner) = module.map_or((0, root), |m| (m.0, m.2));
    let name = krate.type_name(index, parent)?;
    let path_hash = crate::identity::type_path_hash(owner, name);
    let repr = krate.record("repr_options", index)?.take(13)?;
    let layout = match (krate.value::<1>("def_kind", index)?, &repr[..5]) {
        ([2] | [4], [0, 0, 0, 0, 0]) => crate::RecordLayout::Rust,
        ([2], [0, 0, 0, 1, 0]) => crate::RecordLayout::C,
        ([3], [0, 0, 0, 1, 0]) => crate::RecordLayout::CUnion,
        _ => return None,
    };
    (krate.value("def_path_hashes", index)? == path_hash.to_le_bytes()
        && krate.record("visibility", index)?.byte()? == 0
        && krate.position("adt_destructor", index)? == 0
        && krate.position("adt_async_destructor", index)? == 0
        && repr[5..] == root.wrapping_mul(3).wrapping_add(path_hash).to_le_bytes()).then_some(())?;
    let must_use = read_attributes(krate, index, true)?;
    let parameters = type_parameters(krate, index, path_hash, indices, sdk, true, None, &[])?;
    if krate.value::<1>("def_kind", index)? == [4] {
        (krate.array("inherent_impls", index)?.1 == 0
            && krate.array("module_children_reexports", index)?.1 == 0
            && krate.array("ambig_module_children", index)?.1 == 0).then_some(())?;
        let variants = enum_members(krate, index, indices, path_hash, reader, &parameters)?;
        return Some(RecordDefinition {
            layout, must_use, module: module.map(|(_, name, hash, public)| (name, hash, public)),
            name, path_hash, parameters, constructor: None, variants: Some(variants), fields: Vec::new(), methods: Vec::new(),
        });
    }
    let ctor = struct_ctor(krate, index)?;
    let (position, count) = krate.array("associated_item_or_field_def_ids", index)?;
    (indices.len().checked_add(count)? <= 65_535).then_some(())?;
    let mut ids = Read::new(krate.data, position);
    let mut fields = Vec::new();
    let mut names = BTreeSet::new();
    krate.record("type_of", index)?.decode_abbreviated(|ty| {
        (ty.byte()? == 5 && ty.local_def()? == index && ty.leb()? == 1 && ty.local_def()? == index
            && inline_ctor(ty, ctor)? && ty.symbol()? == name && ty.take(2)? == [1, 0] && ty.leb()? == count).then_some(())?;
        for ordinal in 0..count {
            let field = ids.leb()?;
            (field != 0 && indices.insert(field) && krate.value::<1>("def_kind", field)? == [22]).then_some(())?;
            let mut key = krate.record("def_keys", field)?;
            (key.byte()? == 1 && key.leb()? == index && key.byte()? == 6).then_some(())?;
            let field_name = key.symbol()?;
            let field_hash = crate::identity::function_path_hash(path_hash, field_name);
            let mut generics = krate.record("generics_of", field)?;
            let mut clauses = krate.record("explicit_clauses_of", field)?;
            let named = match ctor {
                Some((crate::StructCtor::Tuple, _)) => field_name == alloc::format!("{ordinal}"),
                Some((crate::StructCtor::Unit, _)) => false,
                None => valid_identifier(field_name),
            };
            (named && names.insert(field_name) && key.leb()? == 0
                && krate.value("def_path_hashes", field)? == field_hash.to_le_bytes()
                && krate.value::<1>("safety", field)? == [1]
                && krate.record("mut_restriction", field)?.byte()? == 0
                && krate.position("default_fields", field)? == 0
                && generics.byte()? == 1 && generics.local_def()? == index && generics.leb()? == parameters.len() && generics.take(5)? == [0; 5]
                && clauses.byte()? == 1 && clauses.local_def()? == index && clauses.leb()? == 0
                && ty.local_def()? == field && ty.symbol()? == field_name).then_some(())?;
            read_doc_comments(krate, field)?;
            let public = ty.field_access(krate, field, parent)?;
            let mut value = krate.record("type_of", field)?;
            let kind = reader.read(&mut value, &parameters, 0)?;
            fields.push((field_name, kind, public));
        }
        let flags = if layout == crate::RecordLayout::CUnion {
            (count != 0 && ctor.is_none() && parameters.is_empty()).then_some(())?;
            2
        } else if ctor.is_some() { 12 } else { 4 };
        (ty.take(4)? == [0, 0, flags, 0] && ty.take(13)? == repr && ty.leb()? == parameters.len()).then_some(())?;
        for (slot, &name) in parameters.iter().enumerate() {
            (ty.byte()? == 1).then_some(())?;
            ty.parameter(slot, name)?;
        }
        Some(())
    })?;
    if let Some((kind, id)) = ctor {
        let mut key = krate.record("def_keys", id)?;
        let mut vis = krate.record("visibility", id)?;
        let mut generics = krate.record("generics_of", id)?;
        let mut clauses = krate.record("explicit_clauses_of", id)?;
        let private = fields.iter().any(|(_, _, public)| !public);
        (constructors.remove(&id)? == parent
            && krate.value::<1>("def_kind", id)? == [36 + kind as u8]
            && krate.value("def_path_hashes", id)? == crate::identity::unit_constructor_hash(path_hash).to_le_bytes()
            && key.byte()? == 1 && key.leb()? == index && key.take(2)? == [11, 0]
            && vis.byte()? == u8::from(private) && (!private || vis.leb()? == parent)
            && generics.byte()? == 1 && generics.local_def()? == index && generics.leb()? == parameters.len()
            && generics.take(5)? == [0; 5] && clauses.byte()? == 1 && clauses.local_def()? == index && clauses.byte()? == 0
            && krate.array("attributes", id)?.1 == 0).then_some(())?;
        match kind {
            crate::StructCtor::Unit => {
                (parameters.is_empty() && count == 0
                    && krate.position("type_of", id)? == krate.position("type_of", index)?).then_some(())?;
            }
            crate::StructCtor::Tuple => {
                (krate.position("fn_sig", id)? == krate.position("fn_sig", index)?
                    && krate.value::<1>("constness", id)? == [0]
                    && krate.record("promoted_mir", id)?.leb()? == 0).then_some(())?;
                let (args, output, _, moves) = read_move_body(krate, id, &parameters, reader, Some(0))?;
                let owner = reader.slots.get(&index)?.0;
                (args.len() == count && args.iter().eq(fields.iter().map(|f| &f.1))
                    && moves.into_iter().eq(0..count as u32)
                    && matches!(output, crate::FieldType::Record(slot, ref vars) if slot == owner
                        && vars.iter().cloned().eq((0..parameters.len() as u32).map(crate::FieldType::Parameter)))).then_some(())?;
            }
        }
    }
    let mut record = RecordDefinition {
        layout, must_use, module: module.map(|(_, name, hash, public)| (name, hash, public)),
        name, path_hash, parameters, fields, constructor: ctor.map(|(kind, _)| kind), variants: None, methods: Vec::new(),
    };
    let (at, impl_count) = krate.array("inherent_impls", index)?;
    if impl_count != 0 {
        (indices.len().checked_add(impl_count)? <= 65_535).then_some(())?;
        let expected = crate::FieldType::Record(reader.slots.get(&index)?.0,
            (0..record.parameters.len() as u32).map(crate::FieldType::Parameter).collect());
        let mut method_names = BTreeSet::new();
        let mut implementations = Read::new(krate.data, at);
        for _ in 0..impl_count {
            let implementation = implementations.leb()?;
            let mut key = krate.record("def_keys", implementation)?;
            (key.byte()? == 1 && key.leb()? == parent && key.byte()? == 1).then_some(())?;
            let ordinal = u32::try_from(key.leb()?).ok()?;
            ordinals.entry(parent).or_default().insert(ordinal).then_some(())?;
            let impl_hash = crate::identity::impl_path_hash(owner, ordinal);
            (implementation != 0 && indices.insert(implementation)
                && krate.value::<1>("def_kind", implementation)? == [25]
                && krate.value::<1>("constness", implementation)? == [1]
                && krate.value("def_path_hashes", implementation)? == impl_hash.to_le_bytes()
                && krate.array("attributes", implementation)?.1 == 0
                && krate.position("impl_trait_header", implementation)? == 0).then_some(())?;
            let inherited = type_parameters(krate, implementation, impl_hash, indices, sdk, false, None, &[])?;
            (inherited.len() == record.parameters.len()
                && reader.read(&mut krate.record("type_of", implementation)?, &inherited, 0)? == expected).then_some(())?;
            let (at, methods) = krate.array("associated_item_or_field_def_ids", implementation)?;
            (methods > 0 && indices.len().checked_add(methods)? <= 65_535).then_some(())?;
            let mut ids = Read::new(krate.data, at);
            for _ in 0..methods {
                let method = ids.leb()?;
                (method != 0 && indices.insert(method) && krate.value::<1>("def_kind", method)? == [15]
                    && krate.record("assoc_container", method)?.byte()? == 1).then_some(())?;
                if krate.position("optimized_mir", method)? != 0 {
                    let t = read_transfer(krate, method, indices, sdk, reader, module, Some((implementation, impl_hash, path_hash, &inherited)))?;
                    if t.has_receiver && t.inputs.first() != Some(&expected) { return None; }
                    method_names.insert(t.name).then_some(())?;
                    templates.push(t);
                    continue;
                }
                if !inherited.is_empty() { return None; }
                let [(_, crate::FieldType::Scalar(scalar), _)] = record.fields.as_slice() else { return None; };
                let mut receiver = |ty: &mut Read<'a>| (reader.read(ty, &[], 0)? == expected).then_some(());
                let function = read_callable(krate, method, Some((implementation, ordinal, *scalar, &mut receiver)), module)??;
                method_names.insert(function.name).then_some(())?;
                record.methods.push(function);
            }
        }
    }
    Some(record)
}

/// Accept the actual checked transfer, never a guess from its signature.
/// Every typed local, move, aggregate owner and argument must reconcile.
fn read_transfer<'a>(
    krate: &IndexedCrate<'a>, index: usize, indices: &mut BTreeSet<usize>, sdk: &Sdk,
    fields: &mut FieldReader<'_, 'a>, module: Option<(usize, &'a str, u64, bool)>,
    implementation: Option<(usize, u64, u64, &[&'a str])>,
) -> Option<TransferDefinition<'a>> {
    let (parent, scope) = implementation.map(|(id, hash, ..)| (id, hash))
        .unwrap_or_else(|| module.map_or((0, krate.identity.stable_id), |m| (m.0, m.2)));
    let mut key = krate.record("def_keys", index)?;
    (key.byte()? == 1 && key.leb()? == parent && key.byte()? == 6).then_some(())?;
    let name = key.symbol()?;
    let path_hash = crate::identity::function_path_hash(scope, name);
    (valid_identifier(name) && key.leb()? == 0
        && krate.value("def_path_hashes", index)? == path_hash.to_le_bytes()
        && krate.record("visibility", index)?.byte()? == 0 && krate.value::<1>("constness", index)? == [1]
        && krate.position("mir_for_ctfe", index)? == 0 && krate.record("promoted_mir", index)?.leb()? == 0
        && krate.record("codegen_fn_attrs", index)?.take(20)? == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]
    ).then_some(())?;
    read_doc_comments(krate, index)?;
    let inherited = implementation.map_or(&[][..], |v| v.3);
    let parameters = type_parameters(krate, index, path_hash, indices, sdk, false, implementation.map(|v| v.0), inherited)?;
    let (inputs, output, projected, moves) = read_move_body(krate, index, &parameters, fields, None)?;
    // read_move_body has matched each identifier against its MIR local.
    // An ordinary first argument of the same type is not a receiver.
    let (at, _) = krate.array("fn_arg_idents", index)?;
    let mut names = Read::new(krate.data, at);
    let has_receiver = names.byte()? == 1 && names.symbol()? == "self";
    if has_receiver && implementation.is_none() || projected && !has_receiver { return None; }
    Some(TransferDefinition { has_receiver, owner: implementation.map(|v| v.2), module: module.map(|(_, name, hash, public)| (name, hash, public)),
        name, path_hash, parameters, inputs, output, projected, moves })
}

fn read_move_body<'a>(
    krate: &IndexedCrate<'a>, index: usize, parameters: &[&str], fields: &mut FieldReader<'_, 'a>, constructor: Option<usize>,
) -> Option<(Vec<crate::FieldType>, crate::FieldType, bool, Vec<u32>)> {
    let ctor = constructor.is_some();
    fn info(r: &mut Read<'_>) -> Option<()> {
        r.skip_span()?;
        (r.leb()? == 0).then_some(())
    }
    let mut item = krate.record("type_of", index)?;
    (item.byte()? == 13 && item.local_def()? == index && item.leb()? == 0 && item.leb()? == parameters.len()).then_some(())?;
    for (slot, &param) in parameters.iter().enumerate() {
        (item.byte()? == 1).then_some(())?;
        item.parameter(slot, param)?;
    }
    let mut sig = krate.record("fn_sig", index)?;
    (sig.leb()? == 0).then_some(())?;
    let n = sig.leb()?.checked_sub(1)?;
    (if ctor { n <= u16::MAX as usize } else { (1..=64).contains(&n) }).then_some(())?;
    let mut inputs = Vec::with_capacity(n);
    for _ in 0..n { inputs.push(fields.read(&mut sig, parameters, 0)?); }
    let output = fields.read(&mut sig, parameters, 0)?;
    (sig.take(2)? == [66, 255]).then_some(())?;
    let mut body = |ctfe: bool| {
        let mut r = krate.record(if ctfe { "mir_for_ctfe" } else { "optimized_mir" }, index)?;
        (r.take(2)? == [1, 1]).then_some(())?;
        info(&mut r)?;
        (r.take(3)? == [0, 0, 0]).then_some(())?;
        let mut moves = Vec::with_capacity(n);
        // Check the input local, projection length, discriminant and
        // type independently. The record's declaration is joined once
        // all referenced nominal shapes are available.
        let prefix = r.bytes.get(r.at..)?;
        let projected = !ctor && n == 1 && matches!(inputs[0], crate::FieldType::Record(..))
            && (prefix.starts_with(&[0, 1, 1, 1]) || prefix.starts_with(&[9, 1]) && prefix.get(2) != Some(&1));
        if projected {
            let mut projection = |r: &mut Read<'a>, ty: &crate::FieldType| {
                (r.take(4)? == [1, 1, 1, 1]).then_some(())?;
                let slot = u32::try_from(r.leb()?).ok()?;
                (&fields.read(r, parameters, 0)? == ty).then_some(())?;
                moves.push(slot);
                Some(())
            };
            if r.byte()? == 0 {
                projection(&mut r, &output)?;
                (r.byte()? == 0).then_some(())?;
            } else {
                let crate::FieldType::Tuple(items) = &output else { return None; };
                (r.byte()? == 1 && (2..=64).contains(&items.len()) && r.leb()? == items.len()).then_some(())?;
                for item in items { projection(&mut r, item)?; }
            }
        } else if n == 1 && inputs[0] == output {
            (r.take(5)? == [0, 1, 1, 0, 0]).then_some(())?;
            moves.push(0);
        } else {
            match &output {
                crate::FieldType::Array(element, len) if !ctor && *len == n as u64 => {
                    (r.take(2)? == [9, 0] && &fields.read(&mut r, parameters, 0)? == element.as_ref()).then_some(())?;
                }
                crate::FieldType::Tuple(items) if !ctor && items.len() == n => {
                    (r.take(2)? == [9, 1]).then_some(())?;
                }
                crate::FieldType::Record(slot, args) => {
                    (r.take(2)? == [9, 2] && fields.slots.get(&r.local_def()?)?.0 == *slot
                        && r.leb()? == constructor.unwrap_or(0) && r.leb()? == args.len()).then_some(())?;
                    for arg in args {
                        (r.byte()? == 1 && &fields.read(&mut r, parameters, 0)? == arg).then_some(())?;
                    }
                    (r.take(2)? == [0, 0]).then_some(())?;
                }
                _ => return None,
            }
            (r.leb()? == n).then_some(())?;
            for _ in 0..n {
                (r.byte()? == 1).then_some(())?;
                let slot = r.leb()?.checked_sub(1)?;
                (slot < n && r.leb()? == 0).then_some(())?;
                moves.push(slot as u32);
            }
        }
        (r.take(3)? == [0, 0, 1]).then_some(())?;
        info(&mut r)?;
        (r.take(6)? == [4, 0, 2, if ctfe { 1 } else { 2 }, 1, 0] && r.local_def()? == index && r.take(2)? == [0, 1]).then_some(())?;
        r.skip_span()?;
        (r.take(4)? == [0; 4] && r.leb()? == n + 1).then_some(())?;
        for (i, ty) in core::iter::once(&output).chain(&inputs).enumerate() {
            (r.byte()? == (i == 0) as u8 && &fields.read(&mut r, parameters, 0)? == ty && r.byte()? == 0).then_some(())?;
            info(&mut r)?;
        }
        let (at, count) = krate.array("fn_arg_idents", index)?;
        (count == n && r.leb()? == 0 && r.leb()? == n && r.byte()? == 0 && r.leb()? == if ctor { 0 } else { n }).then_some(())?;
        let mut names = Read::new(krate.data, at);
        for i in 1..=n {
            if ctor { (names.byte()? == 0).then_some(())?; continue; }
            (names.byte()? == 1 && names.symbol()? == r.symbol()?).then_some(())?;
            names.skip_span()?;
            info(&mut r)?;
            (r.take(2)? == [0, 0] && r.leb()? == i && r.take(2)? == [0, 1]
                && r.take(2)? == (i as u16).to_le_bytes()).then_some(())?;
        }
        r.skip_span()?;
        (r.take(9)? == [1, 0, 1, 0, 1, 0, 0, 0, 0]).then_some((projected, moves))
    };
    let moves = body(false)?;
    if ctor && body(true)? != moves { return None; }
    Some((inputs, output, moves.0, moves.1))
}

fn read_scalar_function<'a>(krate: &IndexedCrate<'a>, index: usize) -> Option<Option<ScalarFunction<'a>>> {
    read_callable(krate, index, None, None)
}

type Receiver<'a, 'r> = (usize, u32, crate::ScalarType, &'r mut dyn FnMut(&mut Read<'a>) -> Option<()>);

fn read_callable<'a>(krate: &IndexedCrate<'a>, index: usize, mut receiver: Option<Receiver<'a, '_>>, module: Option<(usize, &'a str, u64, bool)>) -> Option<Option<ScalarFunction<'a>>> {
    match krate.record("visibility", index)?.byte()? {
        0 => {}
        1 => return Some(None),
        _ => return None,
    }
    let mut key = krate.record("def_keys", index)?;
    let (parent, impl_ordinal) = receiver.as_ref().map_or((module.map_or(0, |m| m.0), 0), |(id, ordinal, _, _)| (*id, *ordinal));
    (key.byte()? == 1 && key.leb()? == parent && key.byte()? == 6).then_some(())?;
    let function_name = key.symbol()?;
    (valid_identifier(function_name) && key.leb()? == 0).then_some(())?;

    read_doc_comments(krate, index)?;
    let mut generics = krate.record("generics_of", index)?;
    let mut clauses = krate.record("explicit_clauses_of", index)?;
    let parent_hash = if receiver.is_some() {
        (generics.byte()? == 1 && generics.local_def()? == parent
            && clauses.byte()? == 1 && clauses.local_def()? == parent).then_some(())?;
        crate::identity::impl_path_hash(module.map_or(krate.identity.stable_id, |m| m.2), impl_ordinal)
    } else {
        (generics.byte()? == 0 && clauses.byte()? == 0).then_some(())?;
        module.map_or(krate.identity.stable_id, |m| m.2)
    };
    let constness = krate.value::<1>("constness", index)?;
    (generics.take(5)? == [0; 5] && clauses.byte()? == 0).then_some(())?;
    let late = generics.byte()?;
    if late == 1 { generics.skip_span()?; }
    let mut codegen = krate.record("codegen_fn_attrs", index)?;
    // Both the default and InlineAttr::Never use the existing out-of-line call.
    (codegen.byte()? == 0 && matches!(codegen.byte()?, 0 | 3) && codegen.byte()? == 0).then_some(())?;
    let no_mangle = match codegen.byte()? {
        0 => false,
        1 if module.is_none() && receiver.is_none() && constness == [1] && codegen.symbol()? == function_name => true,
        _ => return None,
    };
    (codegen.take(9)? == [0; 9] && codegen.byte()? == 2
        && codegen.take(6)? == [0; 6]).then_some(())?;
    let mut signature = krate.record("fn_sig", index)?;
    // Check both copies of the binder. Unknown lifetime relationships
    // cannot be erased to independent inputs on import.
    let binders = signature.leb()?;
    (binders <= 64 && late == u8::from(binders != 0)).then_some(())?;
    if binders != 0 {
        let mut item = krate.record("type_of", index)?;
        (item.byte()? == 13 && item.local_def()? == index && item.leb()? == binders).then_some(())?;
        for _ in 0..binders {
            (signature.take(2)? == [1, 0] && item.take(2)? == [1, 0]).then_some(())?;
        }
        (item.byte()? == 0).then_some(())?;
    }
    let count = signature.leb()?;
    (0 < count && count <= 65).then_some(())?;
    let mut parameters = Vec::with_capacity(count - 1);
    if receiver.is_some() {
        let (at, args) = krate.array("fn_arg_idents", index)?;
        let mut names = Read::new(krate.data, at);
        (count >= 2 && args == count - 1 && names.byte()? == 1 && names.symbol()? == "self").then_some(())?;
        // Decode the reference binder before the nominal receiver.
        // Both borrowed and by-value calls require the exact same owner.
    }
    let mut region = 0;
    while parameters.len() < count - 1 {
        if signature.bytes.get(signature.at) == Some(&14) {
            (receiver.is_none() && constness == [1] && signature.take(2)? == [14, 0]).then_some(())?;
            let count = signature.leb()?;
            (1..=65).contains(&count).then_some(())?;
            let inputs = (1..count).map(|_| signature.scalar_type().filter(|s| s.direct_c_integer()))
                .collect::<Option<alloc::boxed::Box<[_]>>>()?;
            let output = signature.scalar_type().filter(|s| s.direct_c_integer())?;
            let extern_c = match signature.take(2)? { [64, 255] => true, [66, 255] => false, _ => return None };
            parameters.push(crate::InputType::Function { extern_c, inputs, output });
            continue;
        }
        let borrowed = signature.bytes.get(signature.at) == Some(&12);
        if borrowed {
            (region < binders && signature.take(4)? == [12, 1, 0, 0]
                && signature.leb()? == region && signature.byte()? == 0).then_some(())?;
            region += 1;
        }
        let referent = if let Some((_, _, scalar, read_receiver)) = receiver.as_mut().filter(|_| parameters.is_empty()) {
            read_receiver(&mut signature)?;
            *scalar
        } else {
            signature.scalar_type()?
        };
        let input = if borrowed {
            let mutable = match signature.byte()? { 0 => false, 1 => true, _ => return None };
            crate::InputType::Borrow { referent, mutable }
        } else {
            crate::InputType::Value(referent)
        };
        parameters.push(input);
    }
    (region == binders).then_some(())?;
    let result = signature.scalar_type()?;
    let extern_c = match signature.take(2)? {
        [66, 255] => false,
        [64, 255] if receiver.is_none() && binders == 0 && constness == [1]
            && result.direct_c_integer() && parameters.iter().all(|p| matches!(p, crate::InputType::Value(t) if t.direct_c_integer())) => true,
        _ => return None,
    };
    let path_hash = u64::from_le_bytes(krate.value("def_path_hashes", index)?);
    (path_hash == crate::identity::function_path_hash(parent_hash, function_name)).then_some(())?;
    let const_body = match constness {
        [1] if krate.position("mir_for_ctfe", index)? == 0 => None,
        [0] if receiver.is_none() && binders == 0 => {
            let scalars = parameters.iter().map(|p| p.scalar()).collect::<Option<Vec<_>>>()?;
            Some(read_const_body(krate, index, &scalars, result)?)
        }
        _ => return None,
    };
    Some(Some(ScalarFunction { no_mangle, extern_c, module: module.map(|(_, name, hash, public)| (name, hash, public)), const_body, impl_ordinal, name: function_name, parameters, result, path_hash }))
}

/// Admit only a complete post-cleanup body whose single statement copies
/// a scalar argument into the return place. Never infer const semantics
/// from the function signature, symbol or constness flag alone.
enum Initializer {
    Scalar(crate::ScalarBody),
    Array(Vec<u64>),
}

fn read_const_body(
    krate: &IndexedCrate<'_>, index: usize, params: &[crate::ScalarType], result: crate::ScalarType,
) -> Option<crate::ScalarBody> {
    let Initializer::Scalar(body) = read_initializer(krate, index, params, result, None)? else { return None; };
    Some(body)
}

fn read_initializer(
    krate: &IndexedCrate<'_>, index: usize, params: &[crate::ScalarType], result: crate::ScalarType,
    length: Option<usize>,
) -> Option<Initializer> {
    use crate::{ScalarOp, ScalarBody};
    fn source(r: &mut Read<'_>) -> Option<()> {
        r.skip_span()?;
        (r.leb()? == 0).then_some(())
    }
    fn place(r: &mut Read<'_>) -> Option<usize> {
        let local = r.leb()?;
        (r.leb()? == 0).then_some(local)
    }
    fn literal(r: &mut Read<'_>) -> Option<crate::ScalarStep> {
        r.skip_span()?;
        (r.take(4)? == [0, 2, 0, 0]).then_some(())?;
        let size = usize::from(r.byte()?);
        let mut bytes = [0; 8];
        bytes.get_mut(..size)?.copy_from_slice(r.take(size)?);
        let ty = r.scalar_type()?;
        (ty.literal_bytes() == size).then_some(crate::ScalarStep::Literal(ty, u64::from_le_bytes(bytes)))
    }
    (krate.record("const_conditions", index)?.take(2)? == [0, 0]
        && krate.record("promoted_mir", index)?.leb()? == 0
        && krate.position("trivial_const", index)? == 0).then_some(())?;
    let mut r = krate.record("mir_for_ctfe", index)?;
    let blocks = r.leb()?;
    (1..=128).contains(&blocks).then_some(())?;
    let mut count = 0usize;
    let mut pending = None;
    let mut ops = Vec::new();
    let mut argument = None;
    let mut elements = None;
    for block in 0..blocks {
        let last = block + 1 == blocks;
        let start = count;
        count = count.checked_add(r.leb()?)?;
        (start < count && count <= 128).then_some(())?;
        for i in start..count {
            source(&mut r)?;
            let dst = if last && i + 1 == count { 0 } else { params.len() + 1 + i };
            (r.byte()? == 0 && place(&mut r)? == dst).then_some(())?;
            match r.byte()? {
                9 if blocks == 1 && count == 1 && params.is_empty() => {
                    let n = length?;
                    (n <= crate::field_type::MAX_CONSTANT_ELEMENTS && r.byte()? == 0
                        && r.scalar_type()? == result && r.leb()? == n).then_some(())?;
                    let mut values = Vec::with_capacity(n);
                    for _ in 0..n {
                        (r.byte()? == 2).then_some(())?;
                        let crate::ScalarStep::Literal(kind, bits) = literal(&mut r)? else { return None; };
                        (kind == result && result.valid_bits(bits)).then_some(())?;
                        values.push(bits);
                    }
                    elements = Some(values);
                }
                0 => {
                    match r.byte()? {
                        0 if blocks == 1 && count == 1 => argument = Some(place(&mut r)?.checked_sub(1)?),
                        2 => ops.push(literal(&mut r)?),
                        _ => return None,
                    }
                    (r.byte()? == 0).then_some(())?;
                }
                6 => {
                    let tag = r.byte()?;
                    (r.byte()? == 0).then_some(())?;
                    let a = place(&mut r)?.checked_sub(1)?;
                    if tag == 16 {
                        (r.byte()? == 2).then_some(())?;
                        (literal(&mut r)? == crate::ScalarStep::Literal(
                            crate::ScalarType::Integer(crate::IntegerType::U64), 1)).then_some(())?;
                        ops.push(crate::ScalarStep::HalfU64(a));
                    } else {
                        let op = match tag {
                            3 => ScalarOp::Sub, 12 => ScalarOp::BitAnd, 13 => ScalarOp::BitOr,
                            18 => ScalarOp::Eq, 19 => ScalarOp::Lt, 20 => ScalarOp::Le,
                            21 => ScalarOp::Ne, 22 => ScalarOp::Ge, 23 => ScalarOp::Gt,
                            _ => return None,
                        };
                        (r.byte()? == 0).then_some(())?;
                        let b = place(&mut r)?.checked_sub(1)?;
                        ops.push(if let Some((x, y, flag)) = pending.take() {
                            (op == ScalarOp::Sub && (a, b) == (x, y)).then_some(())?;
                            crate::ScalarStep::CheckedSubU64(a, b, flag)
                        } else {
                            crate::ScalarStep::Binary(op, a, b)
                        });
                    }
                }
                _ => return None,
            }
            (r.byte()? == 0).then_some(())?;
            // Every asserted edge must resume at its matching operation.
            pending.is_none().then_some(())?;
        }
        if !last {
            (r.take(2)? == [0, 1]).then_some(())?;
            source(&mut r)?;
            (r.take(2)? == [9, 0]).then_some(())?;
            let flag = place(&mut r)?.checked_sub(1)?;
            (r.take(4)? == [0, 1, 3, 0]).then_some(())?;
            let a = place(&mut r)?.checked_sub(1)?;
            (r.byte()? == 0).then_some(())?;
            let b = place(&mut r)?.checked_sub(1)?;
            (r.leb()? == block + 1 && r.take(2)? == [0, 0]).then_some(())?;
            pending = Some((a, b, flag));
        }
    }
    let body = if let Some(elements) = elements {
        Initializer::Array(elements)
    } else {
        let body = argument.map_or(ScalarBody::Expression(ops), ScalarBody::Argument);
        (length.is_none() && body.valid(params, result)).then_some(())?;
        Initializer::Scalar(body)
    };
    (r.take(2)? == [0, 1]).then_some(())?;
    source(&mut r)?;
    (r.take(4)? == [4, 0, 2, 1] && r.leb()? == 2 // Return, Runtime(PostCleanup)
        && r.byte()? == 0 && r.local_def()? == index && r.byte()? == 0 && r.leb()? == 1).then_some(())?;
    r.skip_span()?;
    (r.take(4)? == [0; 4] && r.leb()? == params.len() + count).then_some(())?;
    for (i, &kind) in core::iter::once(&result).chain(params).enumerate() {
        (r.byte()? == u8::from(i == 0)).then_some(())?;
        if let Some(n) = length {
            (i == 0 && r.byte()? == 8 && r.scalar_type()? == kind && r.array_length()? == n as u64).then_some(())?;
        } else {
            (r.scalar_type()? == kind).then_some(())?;
        }
        (r.byte()? == 0).then_some(())?;
        source(&mut r)?;
    }
    if let Initializer::Scalar(ScalarBody::Expression(ops)) = &body {
        for step in ops.iter().take(count - 1) {
            (r.byte()? == 1 && r.scalar_type()? == step.result() && r.byte()? == 0).then_some(())?;
            source(&mut r)?;
        }
    }
    (r.leb()? == 0 && r.leb()? == params.len() && r.byte()? == 0 && r.leb()? == params.len()).then_some(())?;
    let (at, count) = krate.array("fn_arg_idents", index)?;
    (count == params.len()).then_some(())?;
    let mut names = Read::new(krate.data, at);
    for i in 1..=params.len() {
        (names.byte()? == 1 && names.symbol()? == r.symbol()?).then_some(())?;
        names.skip_span()?;
        source(&mut r)?;
        (r.take(2)? == [0, 0] && place(&mut r)? == i && r.byte()? == 1
            && r.take(2)? == (i as u16).to_le_bytes()).then_some(())?;
    }
    r.skip_span()?;
    (r.take(8)? == [1, 0, 0, 0, 0, 0, 0, 0]).then_some(body)
}

fn read_doc_comments(krate: &IndexedCrate<'_>, index: usize) -> Option<()> {
    read_attributes(krate, index, false).map(|_| ())
}

fn read_attributes(krate: &IndexedCrate<'_>, index: usize, nominal: bool) -> Option<bool> {
    let (at, count) = krate.array("attributes", index)?;
    (count <= krate.data.len().saturating_sub(at) / 5).then_some(())?;
    let mut attributes = Read::new(krate.data, at);
    let mut marked = false;
    for _ in 0..count {
        (attributes.byte()? == 0).then_some(())?;
        let kind = attributes.byte()?;
        match kind {
            schema::MUST_USE if nominal && !marked => marked = true,
            schema::DOC_COMMENT if attributes.take(2)? == [0, 0] && attributes.byte()? <= 1 => {}
            _ => return None,
        }
        let start = attributes.at;
        let tag = attributes.byte()?;
        match tag & 3 {
            // Local root-context span. Smaller lengths are in the tag.
            0 if tag & 4 != 0 => {
                let lo = attributes.leb()?;
                let len = if tag >> 3 == 31 { attributes.leb()? } else { usize::from(tag >> 3) };
                u32::try_from(lo.checked_add(len)?).ok()?;
                u32::try_from(attributes.leb()?).ok()?;
            }
            3 => {
                let width = usize::from(tag >> 3);
                (1..=8).contains(&width).then_some(())?;
                let mut bytes = [0; 8];
                bytes[..width].copy_from_slice(attributes.take(width)?);
                let value = usize::try_from(u64::from_le_bytes(bytes)).ok()?;
                let previous = if tag & 4 == 0 { value } else { start.checked_sub(value)? };
                (previous > 0 && previous < start).then_some(())?;
            }
            _ => return None,
        }
        if kind == schema::MUST_USE {
            (attributes.byte()? == 0).then_some(())?;
        } else {
            attributes.symbol()?;
        }
    }
    Some(marked)
}

fn only_implicit_prelude_reexport(data: &[u8], value: [u8; 16], dependency: &str) -> Option<bool> {
    let (offset, count) = read_interleaved(value)?;
    match count {
        0 => Some(true),
        1 => {
            let mut child = Read::new(data, offset);
            (child.symbol()? == dependency).then_some(())?;
            // Discard the observed indirect span without using it as semantic authority.
            let tag = child.byte()?;
            let width = usize::from(tag >> 3);
            (tag & 3 == 3 && (1..=8).contains(&width)).then_some(())?;
            child.take(width)?;
            // Res::Def(Mod, dependency:root), restricted to current root, one ExternCrate def.
            Some(child.take(9)? == [0, 0, 1, 0, 1, 0, 0, 1, 2] && child.leb()? == 0 && child.leb()? != 0)
        }
        _ => Some(false),
    }
}

fn read_interleaved(pair: [u8; 16]) -> Option<(usize, usize)> {
    let mut at = [0; 8];
    let mut len = [0; 8];
    for i in 0..8 {
        at[i] = pair[2 * i];
        len[i] = pair[2 * i + 1];
    }
    Some((native_size(&at)?, native_size(&len)?))
}

fn native_size(value: &[u8]) -> Option<usize> {
    usize::try_from(u64::from_le_bytes(value.try_into().ok()?)).ok()
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().enumerate().all(|(index, byte)| byte == b'_' || byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit())
}

/// Match a real full metadata artifact with the metadata carried by its archive.
pub fn archive_metadata_matches(full: &[u8], embedded: &[u8], name: &str) -> bool {
    archive_metadata_matches_for_target(full, embedded, name, crate::MetadataTarget::LinuxX86_64)
}

pub fn archive_metadata_matches_for_target(full: &[u8], embedded: &[u8], name: &str, target: crate::MetadataTarget) -> bool {
    if full == embedded { return true; }
    let matches = || -> Option<()> {
        let stub = embedded.strip_suffix(b"rust-end-file")?;
        (stub.starts_with(schema::METADATA_HEADER) && stub.get(16..24)? == [0; 8]
            && stub.get(24..40)? == full.get(24..40)?).then_some(())?;
        let root = native_size(stub.get(8..16)?)?;
        let mut prefix = Read::new(stub, 40);
        (prefix.text()? == Read::new(full, 40).text()? && prefix.at == root).then_some(())?;
        let mut header = Read::new(stub, root);
        (header.byte()? == 0 && header.text()? == target.triple() && header.symbol()? == name
            && header.take(2)? == [0, 1] && header.at == stub.len()).then_some(())
    };
    matches().is_some()
}

pub fn archive_object_members(data: &[u8]) -> Option<Vec<&str>> {
    let payload = data.strip_suffix(b"rust-end-file")?;
    let mut r = Read::new(payload, 0);
    let count = r.leb()?;
    (count <= payload.len()).then_some(())?;
    let objects = (0..count).map(|_| r.text()).collect::<Option<Vec<_>>>()?;
    // This deliberately shares the admitted original native-lib inventory.
    (r.leb()? == 0 && r.at == payload.len()).then_some(objects)
}

#[cfg(test)]
mod scalar_tests {
    use super::Read;
    use crate::{IntegerType, ScalarType};

    #[test]
    fn array_lengths_are_typed_concrete_target_values() {
        let record = [5, 3, 0, 0, 8, 0x78, 0x56, 0x34, 0x12, 0, 0, 0, 0];
        let mut r = Read::new(&record, 0);
        assert_eq!(r.array_length(), Some(0x12345678));
        assert_eq!(r.at, record.len());
        for end in 0..record.len() {
            assert!(Read::new(&record[..end], 0).array_length().is_none());
        }
        for index in 0..5 {
            let mut wrong = record;
            wrong[index] ^= 1;
            assert!(Read::new(&wrong, 0).array_length().is_none());
        }
        let abbreviated = [3, 0, 5, 128, 1, 0, 8, 42, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(Read::new(&abbreviated, 2).array_length(), Some(42));
    }

    #[test]
    fn scalar_identity_and_abbreviations_consume_exactly_the_declared_type() {
        // The last three records refer to the bool, char and u32 at 0, 1 and 2.
        let mut input = Read::new(&[0, 1, 3, 3, 128, 1, 129, 1, 130, 1, 66, 255], 0);
        for ty in [ScalarType::Bool, ScalarType::Char, ScalarType::Integer(IntegerType::U32)].repeat(2) {
            assert_eq!(input.scalar_type(), Some(ty));
        }
        assert_eq!(input.take(2), Some(&[66, 255][..]));
        assert!(Read::new(&[0], 0).integer_type().is_none());
        assert!(Read::new(&[1], 0).integer_type().is_none());
        for bad in [&[3][..], &[2, 6], &[4], &[128, 1], &[129, 1], &[128]] {
            assert!(Read::new(bad, 0).scalar_type().is_none(), "{bad:?}");
        }
        assert!(Read::new(&[3, 128, 1], 1).scalar_type().is_none());
        assert!(Read::new(&[128, 1, 128, 1], 2).scalar_type().is_none());
    }
}
