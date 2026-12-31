// Copyright the Rust Project Developers. Licensed under MIT OR Apache-2.0.
// Checked type-family records in the pinned rustc_metadata v12 schema.
use super::{Array, Context};
use crate::identity::{function_path_hash, lifetime_path_hash, sole_impl_hash, type_path_hash, unit_constructor_hash};
use crate::upstream::{codec::Encoder, odht_writer::HashTableOwned};
use crate::{StructCtor, NamedDefinition, ProjectionFamily, ProjectionReferent, Record, Sdk, Span};
use alloc::{string::String, vec::Vec};

const RECEIVER: u32 = 1;
const CONSTRUCTOR: u32 = 2;
const FAMILY: u32 = 3;
const ITEM: u32 = 4;
const DECLARATION_LIFETIME: u32 = 5;
const IMPLEMENTATION: u32 = 6;
const ASSIGNMENT: u32 = 7;
const ASSIGNMENT_LIFETIME: u32 = 8;
pub(super) const FIRST_FUNCTION: u32 = ASSIGNMENT_LIFETIME + 1;

struct Definition<'a> {
    index: u32,
    parent: u32,
    key: u8,
    kind: u8,
    hash: u64,
    name: Option<&'a str>,
    span: Span,
    ident_span: Option<Span>,
}

impl Definition<'_> {
    fn write(&self, cx: &mut Context) {
        self.write_key(cx, 0, &[]);
    }

    fn write_key(&self, cx: &mut Context, ordinal: u32, docs: &[crate::DocComment]) {
        self.write_attributes(cx, ordinal, docs, None);
    }

    fn write_attributes(&self, cx: &mut Context, ordinal: u32, docs: &[crate::DocComment], mark: Option<Span>) {
        let index = self.index as usize;
        cx.table("def_path_hashes").set(index, &self.hash.to_le_bytes());
        cx.table("def_kind").set(index, &[self.kind]);
        cx.fact("def_keys", index, |cx| {
            cx.opaque.emit_u8(1);
            cx.local_def(self.parent);
            cx.opaque.emit_u8(self.key);
            if let Some(name) = self.name {
                cx.symbol(name);
            }
            cx.opaque.emit_u32(ordinal);
        });
        cx.fact("def_span", index, |cx| cx.span(self.span));
        if let Some(span) = self.ident_span {
            cx.fact("def_ident_span", index, |cx| cx.span(span));
        }
        cx.attributes(index, docs, mark);
    }
}

fn named(index: u32, parent: u32, kind: u8, hash: u64, data: &NamedDefinition) -> Definition<'_> {
    Definition {
        index, parent, kind, hash, key: 5, name: Some(&data.name),
        span: data.span, ident_span: Some(data.name_span),
    }
}

fn lifetime(index: u32, parent: u32, name: &str, span: Span, hash: u64) -> Definition<'_> {
    Definition { index, parent, key: 8, kind: 23, hash, name: Some(name), span, ident_span: Some(span) }
}

fn public(cx: &mut Context, index: u32) {
    cx.fact("visibility", index as usize, |cx| cx.opaque.emit_u8(0));
}

fn empty_generics(cx: &mut Context) {
    cx.opaque.emit_raw_bytes(&[0; 7]);
}

fn early_region(cx: &mut Context, slot: u32, name: &str) {
    cx.opaque.emit_u8(0);
    cx.opaque.emit_u32(slot);
    cx.symbol(name);
}

fn self_type(cx: &mut Context) {
    cx.opaque.emit_u8(24);
    cx.opaque.emit_u32(0);
    cx.symbol("Self");
}

fn lifetime_generics(cx: &mut Context, parent: u32, parameter: u32, slot: u32, name: &str) {
    cx.opaque.emit_u8(1);
    cx.def(parent);
    cx.opaque.emit_u32(slot);
    cx.opaque.emit_usize(1);
    cx.symbol(name);
    cx.def(parameter);
    cx.opaque.emit_u32(slot);
    cx.opaque.emit_raw_bytes(&[0, 0]); // Pure-wrt-drop is false, kind Lifetime.
    cx.opaque.emit_usize(1);
    cx.def(parameter);
    cx.opaque.emit_u32(slot);
    cx.opaque.emit_raw_bytes(&[u8::from(slot == 1), 0, 0]);
}

fn size_bound(cx: &mut Context, target: usize, family: &ProjectionFamily) {
    cx.opaque.emit_raw_bytes(&[0, 0, 0, 1]); // Binder, Predicate::Clause, Trait, core CrateNum.
    cx.opaque.emit_usize(target);
    cx.opaque.emit_raw_bytes(&[1, 1]); // One argument, GenericArg::Type.
    cx.opaque.emit_raw_bytes(&[23, 1, 0]); // TyKind::Alias, IsRigid::No, Projection.
    cx.def(ITEM);
    cx.opaque.emit_raw_bytes(&[2, 1]);
    self_type(cx);
    cx.opaque.emit_u8(0); // GenericArg::Lifetime
    early_region(cx, 1, &family.lifetime);
    cx.opaque.emit_u8(0); // ClausePolarity::Positive
    cx.span(family.item.name_span);
}

fn default_repr(cx: &mut Context, seed: u64) {
    record_repr(cx, seed, crate::RecordLayout::Rust);
}

fn record_repr(cx: &mut Context, seed: u64, layout: crate::RecordLayout) {
    // rustc_abi::ReprOptions, ReprFlags::IS_C. No integer tag, explicit
    // alignment, packing or scalable vector. See source-slices.json.
    cx.opaque.emit_raw_bytes(&[0, 0, 0, u8::from(layout != crate::RecordLayout::Rust), 0]);
    cx.opaque.emit_raw_bytes(&seed.to_le_bytes());
}

fn unit_type(cx: &mut Context, name: &str, seed: u64) {
    cx.opaque.emit_u8(5); // TyKind::Adt and its AdtDefData.
    cx.def(RECEIVER);
    cx.opaque.emit_usize(1);
    cx.def(RECEIVER);
    cx.opaque.emit_raw_bytes(&[1, 1]);
    cx.def(CONSTRUCTOR);
    cx.symbol(name);
    cx.opaque.emit_raw_bytes(&[1, 0, 0, 0, 0, 12, 0]); // Unit variant/discriminant and AdtFlags.
    default_repr(cx, seed);
    cx.opaque.emit_usize(0);
}

/// Rust stores the variant and its fields both inside TyKind::Adt and in
/// per-definition queries. Use the same ordered field IDs for both views.
fn record_header(cx: &mut Context, id: u32, record: &Record, seed: u64, parent: u32) {
    cx.opaque.emit_u8(5); // TyKind::Adt
    cx.def(id);
    if let Some(variants) = &record.variants {
        cx.opaque.emit_usize(variants.len());
        let mut child = id + 1 + record.parameters.len() as u32;
        for (i, variant) in variants.iter().enumerate() {
            cx.def(child);
            cx.opaque.emit_bool(variant.constructor.is_some());
            if let Some(ctor) = variant.constructor {
                cx.opaque.emit_u8(ctor as u8);
                cx.def(child + 1);
            }
            cx.symbol(&variant.definition.name);
            cx.opaque.emit_u8(1); // VariantDiscr::Relative
            cx.opaque.emit_u32(i as u32);
            cx.opaque.emit_usize(variant.fields.len());
            let first = child + 1 + u32::from(variant.constructor.is_some());
            for (slot, field) in variant.fields.iter().enumerate() {
                cx.def(first + slot as u32);
                cx.symbol(&field.definition.name);
                cx.opaque.emit_raw_bytes(&[0, 0, 1, 0]); // inherited public access, safe, no default
            }
            cx.opaque.emit_raw_bytes(&[0, 0]);
            child += variant.width() as u32;
        }
        cx.opaque.emit_raw_bytes(&[1, 0]); // AdtFlags::IS_ENUM
        default_repr(cx, seed);
        cx.opaque.emit_usize(record.parameters.len());
        return;
    }
    cx.opaque.emit_usize(1);
    cx.def(id); // A struct is its own sole variant.
    if let Some(ctor) = record.constructor {
        cx.opaque.emit_raw_bytes(&[1, ctor as u8]);
        cx.def(id + record.width() as u32 - 1);
    } else {
        cx.opaque.emit_u8(0);
    }
    cx.symbol(&record.definition.name);
    cx.opaque.emit_raw_bytes(&[1, 0]); // VariantDiscr::Relative(0)
    cx.opaque.emit_usize(record.fields.len());
    for (slot, field) in record.fields.iter().enumerate() {
        cx.def(id + 1 + (slot + record.parameters.len()) as u32);
        cx.symbol(&field.definition.name);
        // The inline FieldDef uses a full DefId for restricted visibility.
        // The per-definition visibility table uses a local DefIndex.
        cx.opaque.emit_u8(u8::from(!field.public));
        if !field.public { cx.def(parent); }
        cx.opaque.emit_raw_bytes(&[0, 1, 0]); // unrestricted mutation, Safe, no default
    }
    cx.opaque.emit_raw_bytes(&[0, 0]); // Untainted, exhaustive.
    // IS_STRUCT | HAS_CTOR
    let flags = if record.layout == crate::RecordLayout::CUnion { 2 }
        else if record.constructor.is_some() { 12 } else { 4 };
    cx.opaque.emit_raw_bytes(&[flags, 0]);
    record_repr(cx, seed, record.layout);
    cx.opaque.emit_usize(record.parameters.len());
}

fn record_type(cx: &mut Context, id: u32, record: &Record, seed: u64, parent: u32) {
    record_header(cx, id, record, seed, parent);
    for (slot, param) in record.parameters.iter().enumerate() {
        cx.opaque.emit_u8(1); // GenericArg::Type
        parameter_type(cx, slot as u32, &param.name);
    }
}

pub(super) struct TraitImpl<'a> {
    pub id: u32,
    pub ordinal: u32,
    pub subject: crate::TraitSubject<crate::ScalarType>,
    pub declaration: u32,
    pub family: &'a crate::Trait,
    pub methods: Vec<u32>,
}

pub(super) fn root_record_type(cx: &mut Context, root: u64, owner: u32, record: &Record) {
    let hash = type_path_hash(root, &record.definition.name);
    record_type(cx, owner, record, root.wrapping_mul(3).wrapping_add(hash), 0);
}

pub(super) struct Inherent<'a> {
    pub id: u32,
    pub owner: u32,
    pub ordinal: u32,
    pub scope: u64,
    pub record: &'a Record,
    pub parameters: &'a [NamedDefinition],
    pub span: Span,
    pub methods: Vec<u32>,
}

/// The pin stores a DefIdMap<Vec<DefId>> for every trait and impl.
/// Each method has an entry even if it declares no return-position
/// impl Trait. A downstream impl queries these rows before comparing types.
fn method_inventory(cx: &mut Context, owner: usize, methods: &[u32]) {
    cx.array_fact("associated_item_or_field_def_ids", owner, methods, |cx, &id| cx.local_def(id));
    cx.fact("associated_types_for_impl_traits_in_trait_or_impl", owner, |cx| {
        cx.opaque.emit_usize(methods.len());
        for &method in methods {
            cx.def(method);
            cx.opaque.emit_usize(0);
        }
    });
}

impl Inherent<'_> {
    fn parent(&self, first_module: u32) -> u32 {
        self.span.file.checked_sub(1).map_or(0, |slot| first_module + slot)
    }

    pub fn self_type(&self, cx: &mut Context, root: u64, first_module: u32) {
        let hash = type_path_hash(self.scope, &self.record.definition.name);
        record_header(cx, self.owner, self.record, root.wrapping_mul(3).wrapping_add(hash), self.parent(first_module));
        for (slot, param) in self.parameters.iter().enumerate() {
            cx.opaque.emit_u8(1);
            parameter_type(cx, slot as u32, &param.name);
        }
    }

    pub fn write(&self, cx: &mut Context, sdk: &Sdk, root: u64, first_module: u32, paths: &mut HashTableOwned) -> Result<(), String> {
        let hash = crate::identity::impl_path_hash(self.scope, self.ordinal);
        if paths.insert(&hash, &self.id).is_some() {
            return Err("metadata impl definition path hash collision".into());
        }
        Definition { index: self.id, parent: self.parent(first_module), key: 1, kind: 25, hash,
            name: None, span: self.span, ident_span: None }.write_key(cx, self.ordinal, &[]);
        let index = self.id as usize;
        cx.table("constness").set(index, &[1]); // NotConst
        cx.fact("expn_that_defined", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        method_inventory(cx, index, &self.methods);
        type_parameters(cx, sdk, paths, self.id, hash, self.parameters, false, None)?;
        cx.fact("type_of", index, |cx| self.self_type(cx, root, first_module));
        Ok(())
    }
}

fn parameter_type(cx: &mut Context, slot: u32, name: &str) {
    cx.opaque.emit_u8(24); // TyKind::Param
    cx.opaque.emit_u32(slot);
    cx.symbol(name);
}

fn type_parameters(
    cx: &mut Context, sdk: &Sdk, paths: &mut HashTableOwned, id: u32, hash: u64,
    all: &[NamedDefinition], record: bool, parent: Option<&Inherent<'_>>,
) -> Result<(), String> {
    let index = id as usize;
    let inherited = parent.map_or(0, |imp| imp.parameters.len());
    let implementation = parent.map(|imp| imp.id);
    let params = &all[inherited..];
    let mut ids = Vec::with_capacity(params.len());
    for param in params {
        let slot = id + 1 + ids.len() as u32;
        let param_hash = type_path_hash(hash, &param.name);
        if paths.insert(&param_hash, &slot).is_some() {
            return Err("metadata parameter definition path hash collision".into());
        }
        named(slot, id, 11, param_hash, param).write(cx);
        cx.fact("object_lifetime_default", slot as usize, |cx| cx.opaque.emit_u8(0));
        ids.push(slot);
    }
    cx.fact("generics_of", index, |cx| {
        cx.opaque.emit_bool(implementation.is_some());
        if let Some(parent) = implementation { cx.def(parent); }
        cx.opaque.emit_usize(inherited);
        cx.opaque.emit_usize(params.len());
        for (slot, (&def, param)) in ids.iter().zip(params).enumerate() {
            cx.symbol(&param.name);
            cx.def(def);
            cx.opaque.emit_usize(inherited + slot);
            cx.opaque.emit_raw_bytes(&[0, 1, 0, 0]); // Type, no default, nonsynthetic.
        }
        cx.opaque.emit_usize(params.len());
        for (slot, &def) in ids.iter().enumerate() {
            cx.def(def);
            cx.opaque.emit_usize(inherited + slot);
        }
        cx.opaque.emit_raw_bytes(&[0, 0, 0]);
    });
    cx.fact("explicit_clauses_of", index, |cx| {
        cx.opaque.emit_bool(implementation.is_some());
        if let Some(parent) = implementation { cx.def(parent); }
        cx.opaque.emit_usize(params.len());
        for (slot, param) in params.iter().enumerate() {
            // Every admitted parameter has the implicit core::marker::Sized bound.
            cx.opaque.emit_raw_bytes(&[0, 0, 0]);
            cx.opaque.emit_usize(sdk.core_ordinal().unwrap());
            cx.opaque.emit_usize(sdk.core_size_traits.unwrap()[0]);
            cx.opaque.emit_raw_bytes(&[1, 1]);
            parameter_type(cx, (inherited + slot) as u32, &param.name);
            cx.opaque.emit_u8(0);
            cx.span(param.name_span);
        }
    });
    if !record {
        // Type parameters of function items are invariant.
        cx.array_fact("variances_of", index, all, |cx, _| cx.opaque.emit_u8(2));
        return Ok(());
    }
    // Parameters occur directly or through other covariant, by-value
    // records. At most one DenseBitSet word is needed.
    cx.array_fact("variances_of", index, params, |cx, _| cx.opaque.emit_u8(0));
    cx.fact("params_in_repr", index, |cx| {
        cx.opaque.emit_usize(params.len());
        cx.opaque.emit_usize(usize::from(!params.is_empty()));
        if !params.is_empty() { cx.opaque.emit_u64((1u64 << params.len()) - 1); }
    });
    Ok(())
}

pub(super) fn array_length(cx: &mut Context, len: u64) {
    // ConstKind::Value, usize, ValTree::Leaf(ScalarInt).
    // This metadata SDK is pinned to x86_64-unknown-linux-gnu.
    cx.opaque.emit_u8(5);
    cx.opaque.emit_raw_bytes(&crate::IntegerType::Usize.metadata_tags());
    cx.opaque.emit_raw_bytes(&[0, 8]);
    cx.opaque.emit_raw_bytes(&len.to_le_bytes());
}

fn field_type(
    cx: &mut Context, field: &crate::FieldType, parameters: &[NamedDefinition], records: &[(u32, u64, &Record, u32)],
) {
    match field {
        crate::FieldType::Scalar(kind) => cx.opaque.emit_raw_bytes(kind.metadata_tags()),
        crate::FieldType::Parameter(slot) => parameter_type(cx, *slot, &parameters[*slot as usize].name),
        crate::FieldType::Array(element, len) => {
            cx.opaque.emit_u8(8); // TyKind::Array
            field_type(cx, element, parameters, records);
            array_length(cx, *len);
        }
        crate::FieldType::Tuple(items) => {
            cx.opaque.emit_u8(22); // TyKind::Tuple, including the empty tuple
            cx.opaque.emit_usize(items.len());
            for item in items { field_type(cx, item, parameters, records); }
        }
        crate::FieldType::Record(owner, args) => {
            let (id, seed, record, parent) = records[*owner as usize];
            record_header(cx, id, record, seed, parent);
            for arg in args {
                cx.opaque.emit_u8(1); // GenericArg::Type
                field_type(cx, arg, parameters, records);
            }
        }
    }
}

pub(super) fn encode_records(
    cx: &mut Context, root: u64, path_map: &mut HashTableOwned, children: &mut Vec<u32>,
    mut id: u32, records: &[Record], sdk: &Sdk,
    first_module: u32, modules: &[crate::Module<'_>], members: &mut [Vec<u32>],
    templates: &[(&crate::Template, u32)], traits: &[(u32, &crate::Trait)], trait_impls: &alloc::collections::BTreeMap<Span, TraitImpl<'_>>,
    inherent: &alloc::collections::BTreeMap<(u32, u32), Inherent<'_>>,
) -> Result<(Array, Array), String> {
    let path = |record: &Record| {
        let owner = record.definition.span.file.checked_sub(1).map_or(root, |i|
            type_path_hash(root, &modules[i as usize].definition.name));
        type_path_hash(owner, &record.definition.name)
    };
    let mut next = id;
    let inventory = records.iter().map(|record| {
        let slot = next;
        next += record.width() as u32;
        let seed = root.wrapping_mul(3).wrapping_add(path(record));
        (slot, seed, record, record.definition.span.file.checked_sub(1).map_or(0, |i| first_module + i))
    }).collect::<Vec<_>>();
    for (ordinal, record) in records.iter().enumerate() {
        let index = id as usize;
        let hash = path(record);
        if path_map.insert(&hash, &id).is_some() {
            return Err("metadata struct definition path hash collision".into());
        }
        let parent = if let Some(i) = record.definition.span.file.checked_sub(1) {
            members[i as usize].push(id);
            first_module + i
        } else {
            children.push(id);
            0
        };
        let kind = if record.variants.is_some() { 4 } else if record.layout == crate::RecordLayout::CUnion { 3 } else { 2 };
        named(id, parent, kind, hash, &record.definition).write_attributes(cx, 0, &record.docs, record.must_use);
        public(cx, id);
        cx.fact("expn_that_defined", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        type_parameters(cx, sdk, path_map, id, hash, &record.parameters, true, None)?;
        let seed = root.wrapping_mul(3).wrapping_add(hash);
        cx.fact("repr_options", index, |cx| record_repr(cx, seed, record.layout));
        if let Some(variants) = &record.variants {
            // The inline AdtDef and the query tables use the same relative
            // discriminants, constructor slots and declaration-order fields.
            let ty = cx.node(|cx| record_type(cx, id, record, seed, parent));
            cx.table("type_of").set_position(index, ty);
            let mut children = Vec::with_capacity(2 * variants.len());
            let mut child = id + 1 + record.parameters.len() as u32;
            for (n, variant) in variants.iter().enumerate() {
                let slot = n as u32;
                let path = type_path_hash(hash, &variant.definition.name);
                if path_map.insert(&path, &child).is_some() {
                    return Err("metadata enum variant identity collision".into());
                }
                named(child, id, 5, path, &variant.definition).write_key(cx, 0, &variant.docs);
                if let Some(kind) = variant.constructor {
                    let ctor = child + 1;
                    let constructor = unit_constructor_hash(path);
                    if path_map.insert(&constructor, &ctor).is_some() {
                        return Err("metadata enum constructor identity collision".into());
                    }
                    Definition { index: ctor, parent: child, key: 11, kind: 38 + kind as u8, hash: constructor,
                        name: None, span: variant.definition.span, ident_span: Some(variant.definition.name_span) }.write(cx);
                }
                let first = child + 1 + u32::from(variant.constructor.is_some());
                for member in child..first {
                    children.push(member);
                    public(cx, member);
                    let m = member as usize;
                    cx.fact("expn_that_defined", m, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
                    if member == child || variant.constructor == Some(StructCtor::Unit) {
                        cx.table("type_of").set_position(m, ty);
                    }
                    if record.parameters.is_empty() {
                        cx.fact("generics_of", m, empty_generics);
                        cx.fact("explicit_clauses_of", m, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
                        cx.array_fact::<()>("variances_of", m, &[], |_, _| unreachable!());
                    } else {
                        constructor_parameters(cx, id, m, &record.parameters);
                    }
                }
                cx.fact("variant_data", child as usize, |cx| {
                    cx.opaque.emit_u32(slot);
                    cx.opaque.emit_u8(1);
                    cx.opaque.emit_u32(slot);
                    cx.opaque.emit_bool(variant.constructor.is_some());
                    if let Some(kind) = variant.constructor {
                        cx.opaque.emit_u8(kind as u8);
                        cx.local_def(child + 1);
                    }
                    cx.opaque.emit_bool(false);
                });
                write_fields(cx, path_map, child, path, first, parent, id, &record.parameters, &variant.fields, &inventory)?;
                if variant.constructor == Some(StructCtor::Tuple) {
                    tuple_constructor(cx, child, child + 1, ordinal, slot, &variant.definition,
                        &variant.fields, &inventory);
                }
                child += variant.width() as u32;
            }
            cx.array_fact("module_children_non_reexports", index, &children, |cx, child| cx.local_def(*child));
            id += record.width() as u32;
            continue;
        }
        let ty = cx.node(|cx| record_type(cx, id, record, seed, parent));
        cx.table("type_of").set_position(index, ty);
        let ctor = id + record.width() as u32 - 1;
        cx.fact("variant_data", index, |cx| {
            cx.opaque.emit_raw_bytes(&[0, 1, 0]); // variant zero, relative discriminant
            if let Some(kind) = record.constructor {
                cx.opaque.emit_raw_bytes(&[1, kind as u8]);
                cx.local_def(ctor);
            } else {
                cx.opaque.emit_u8(0);
            }
            cx.opaque.emit_bool(false);
        });
        if let Some(kind) = record.constructor {
            let path = unit_constructor_hash(hash);
            if path_map.insert(&path, &ctor).is_some() {
                return Err("metadata struct constructor identity collision".into());
            }
            if parent == 0 { children.push(ctor); } else { members[(parent - first_module) as usize].push(ctor); }
            let i = ctor as usize;
            let item = &record.definition;
            Definition { index: ctor, parent: id, key: 11, kind: 36 + kind as u8, hash: path,
                name: None, span: item.span, ident_span: Some(item.name_span) }.write(cx);
            cx.fact("visibility", i, |cx| {
                let restricted = record.fields.iter().any(|field| !field.public);
                cx.opaque.emit_bool(restricted);
                if restricted { cx.local_def(parent); }
            });
            constructor_parameters(cx, id, i, &record.parameters);
            if kind == StructCtor::Unit {
                cx.table("type_of").set_position(i, ty);
            } else {
                tuple_constructor(cx, id, ctor, ordinal, 0, &record.definition, &record.fields, &inventory);
            }
        }
        write_fields(cx, path_map, id, hash, id + 1 + record.parameters.len() as u32,
            parent, id, &record.parameters, &record.fields, &inventory)?;
        id += record.width() as u32;
    }
    for &(template, def) in templates {
        let item = &template.definition;
        let implementation = template.implementation.as_ref().map(|(_, span)| &inherent[&(span.file, span.lo)]);
        let (parent, scope) = if let Some(imp) = implementation {
            (imp.id, crate::identity::impl_path_hash(imp.scope, imp.ordinal))
        } else if let Some(slot) = item.span.file.checked_sub(1) {
            members[slot as usize].push(def);
            (first_module + slot, type_path_hash(root, &modules[slot as usize].definition.name))
        } else {
            children.push(def);
            (0, root)
        };
        let hash = function_path_hash(scope, &item.name);
        if def != id || path_map.insert(&hash, &def).is_some() {
            return Err("invalid generic function definition allocation".into());
        }
        id += 1 + (template.parameters.len() - template.inherited) as u32;
        let i = def as usize;
        let kind = if implementation.is_some() {
            cx.fact("assoc_container", i, |cx| cx.opaque.emit_u8(1));
            15
        } else { 12 };
        let mut entry = named(def, parent, kind, hash, item);
        entry.key = 6;
        entry.write_key(cx, 0, &template.docs);
        public(cx, def);
        cx.fact("expn_that_defined", i, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        type_parameters(cx, sdk, path_map, def, hash, &template.parameters, false, implementation)?;
        cx.fact("type_of", i, |cx| fn_type(cx, def, &template.parameters));
        cx.fact("fn_sig", i, |cx| {
            cx.opaque.emit_usize(0);
            cx.opaque.emit_usize(template.inputs.len() + 1);
            for (_, _, ty) in &template.inputs { field_type(cx, ty, &template.parameters, &inventory); }
            field_type(cx, &template.output, &template.parameters, &inventory);
            cx.opaque.emit_raw_bytes(&[66, 255]); // safe Rust, no splat
        });
        cx.array_fact("fn_arg_idents", i, &template.inputs, |cx, (name, span, _)| {
            cx.opaque.emit_u8(1); cx.symbol(name); cx.span(*span);
        });
        cx.table("constness").set(i, &[1]);
        cx.fact("codegen_fn_attrs", i, |cx| super::codegen_attrs(cx, false, None));
        cx.table("cross_crate_inlinable").set(i, &[1]);
        cx.fact("promoted_mir", i, |cx| cx.opaque.emit_usize(0));
        cx.fact("optimized_mir", i, |cx| transfer_body(cx, def, &TransferBody::Function(template), &inventory, false));
    }
    if traits.is_empty() { return Ok((Array::EMPTY, Array::EMPTY)); }
    let core = sdk.core_ordinal().ok_or("missing core")?;
    let meta_sized = sdk.core_size_traits.ok_or("missing size traits")?[1];
    let mut ids = Vec::new();
    let mut groups = Vec::new();
    // Share the record slots, DefIndex allocation and impl disambiguators
    // with the other declarations of this same crate.
    for &(id, t) in traits {
        let hash = type_path_hash(root, &t.definition.name);
        if path_map.insert(&hash, &id).is_some() { return Err("duplicate trait identity".into()); }
        named(id, 0, 6, hash, &t.definition).write(cx);
        cx.fact("expn_that_defined", id as usize, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        children.push(id);
        ids.push(id);
        public(cx, id);
        trait_header(cx, id, t.definition.name_span, core, meta_sized);
        let mut requirements = Vec::with_capacity(t.methods.len());
        for (slot, method) in t.methods.iter().enumerate() {
            let def = id + 1 + slot as u32;
            let index = def as usize;
            let hash = function_path_hash(hash, &method.definition.name);
            if path_map.insert(&hash, &def).is_some() { return Err("duplicate trait item identity".into()); }
            requirements.push(def);
            let mut key = named(def, id, 15, hash, &method.definition);
            key.key = 6;
            key.write(cx);
            public(cx, def);
            cx.fact("assoc_container", index, |cx| cx.opaque.emit_u8(0)); // Trait
            // An associated function inherits the invariant Self parameter.
            cx.array_fact("variances_of", index, &[2u8], |cx, &v| cx.opaque.emit_u8(v));
            cx.table("defaultness").set(index, &[1]); // Default without a body
            cx.table("constness").set(index, &[1]);
            cx.fact("codegen_fn_attrs", index, |cx| super::codegen_attrs(cx, false, None));
            cx.fact("generics_of", index, |cx| {
                cx.opaque.emit_u8(1);
                cx.def(id);
                cx.opaque.emit_raw_bytes(&[1, 0, 0, 1, 0]); // inherited Self
                cx.opaque.emit_bool(method.input.borrowed());
                if method.input.borrowed() { cx.span(method.receiver); }
            });
            cx.fact("explicit_clauses_of", index, |cx| {
                cx.opaque.emit_u8(1);
                cx.def(id);
                cx.opaque.emit_u8(0);
            });
            // The implicit receiver lifetime is bound by both FnSig and
            // FnDef. Only the former applies the reference to Self.
            let binder = |cx: &mut Context| {
                cx.opaque.emit_bool(method.input.borrowed());
                if method.input.borrowed() { cx.opaque.emit_raw_bytes(&[1, 0]); }
            };
            cx.fact("fn_sig", index, |cx| {
                binder(cx);
                cx.opaque.emit_u8(2);
                if method.input.borrowed() { cx.opaque.emit_raw_bytes(&[12, 1, 0, 0, 0, 0]); }
                self_type(cx);
                if let crate::InputType::Borrow { mutable, .. } = method.input { cx.opaque.emit_bool(mutable); }
                cx.opaque.emit_raw_bytes(method.result.metadata_tags());
                cx.opaque.emit_raw_bytes(&[66, 255]);
            });
            cx.fact("type_of", index, |cx| {
                cx.opaque.emit_u8(13);
                cx.def(def);
                binder(cx);
                cx.opaque.emit_raw_bytes(&[1, 1]);
                self_type(cx);
            });
            cx.array_fact("fn_arg_idents", index, &[method.receiver], |cx, &at| {
                cx.opaque.emit_u8(1);
                cx.symbol("self");
                cx.span(at);
            });
        }
        method_inventory(cx, id as usize, &requirements);
        cx.array_fact("module_children_non_reexports", id as usize, &requirements, |cx, &def| cx.local_def(def));
        let mut candidates = Vec::new();
        use crate::TraitSubject;
        for &(subject, span) in &t.implementations {
            let imp = &trait_impls[&span];
            let implementation = imp.id;
            let ordinal = imp.ordinal;
            let hash = crate::identity::impl_path_hash(root, ordinal);
            if path_map.insert(&hash, &implementation).is_some() { return Err("duplicate trait implementation identity".into()); }
            Definition { index: implementation, parent: 0, key: 1, kind: 26, hash, name: None, span, ident_span: None }
                .write_key(cx, ordinal, &[]);
            let index = implementation as usize;
            let self_type = |cx: &mut Context| match subject {
                TraitSubject::Record(slot) => {
                    let (owner, seed, record, parent) = inventory[slot as usize];
                    record_type(cx, owner, record, seed, parent);
                }
                TraitSubject::Scalar(kind) => cx.opaque.emit_raw_bytes(kind.metadata_tags()),
            };
            candidates.push((implementation, subject));
            cx.fact("expn_that_defined", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
            cx.fact("generics_of", index, empty_generics);
            cx.fact("explicit_clauses_of", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
            cx.fact("type_of", index, self_type);
            cx.fact("impl_trait_header", index, |cx| {
                cx.def(id);
                cx.opaque.emit_raw_bytes(&[1, 1]); // one type argument, Self
                self_type(cx);
                cx.opaque.emit_raw_bytes(&[0, 1, 1]); // positive, safe, non-const
            });
            cx.table("impl_is_fully_generic_for_reflection").set(index, &[1]);
            method_inventory(cx, index, &imp.methods);
        }
        if !candidates.is_empty() {
            groups.push((id, cx.array(&candidates, |cx, &(implementation, subject)| {
                cx.local_def(implementation);
                cx.opaque.emit_u8(1); // Some(SimplifiedType)
                match subject {
                    TraitSubject::Record(slot) => {
                        cx.opaque.emit_u8(5);
                        cx.def(inventory[slot as usize].0);
                    }
                    // At the pin Bool, Char, Int and Uint occupy the same
                    // discriminants in SimplifiedType and TyKind.
                    TraitSubject::Scalar(kind) => cx.opaque.emit_raw_bytes(kind.metadata_tags()),
                }
            })));
        }
    }
    let declared = cx.array(&ids, |cx, &id| cx.local_def(id));
    let implementations = cx.array(&groups, |cx, &(id, items)| {
        cx.def(id);
        cx.array_ref(items);
    });
    Ok((declared, implementations))
}

fn fn_type(cx: &mut Context, def: u32, parameters: &[NamedDefinition]) {
    cx.opaque.emit_u8(13);
    cx.def(def);
    cx.opaque.emit_usize(0);
    cx.opaque.emit_usize(parameters.len());
    for (slot, param) in parameters.iter().enumerate() {
        cx.opaque.emit_u8(1);
        parameter_type(cx, slot as u32, &param.name);
    }
}

fn constructor_parameters(cx: &mut Context, id: u32, i: usize, parameters: &[NamedDefinition]) {
    cx.fact("generics_of", i, |cx| {
        cx.opaque.emit_u8(1);
        cx.def(id);
        cx.opaque.emit_usize(parameters.len());
        cx.opaque.emit_raw_bytes(&[0; 5]);
    });
    cx.fact("explicit_clauses_of", i, |cx| {
        cx.opaque.emit_u8(1);
        cx.def(id);
        cx.opaque.emit_usize(0);
    });
    cx.array_fact("variances_of", i, parameters, |cx, _| cx.opaque.emit_u8(2));
}

fn write_fields(
    cx: &mut Context, path_map: &mut HashTableOwned, owner: u32, hash: u64, start: u32,
    parent: u32, generic_parent: u32, parameters: &[NamedDefinition], declarations: &[crate::RecordField],
    inventory: &[(u32, u64, &Record, u32)],
) -> Result<(), String> {
    let mut fields = Vec::with_capacity(declarations.len());
    for field in declarations {
        let field_id = start + fields.len() as u32;
        fields.push(field_id);
        let field_index = field_id as usize;
        // Fields share the ValueNs discriminator with functions, with
        // their owning type or enum variant as the parent of the stable path.
        let field_hash = function_path_hash(hash, &field.definition.name);
        if path_map.insert(&field_hash, &field_id).is_some() {
            return Err("metadata field definition path hash collision".into());
        }
        Definition { key: 6, ..named(field_id, owner, 22, field_hash, &field.definition) }
            .write_key(cx, 0, &field.docs);
        cx.fact("visibility", field_index, |cx| {
            cx.opaque.emit_u8(u8::from(!field.public));
            if !field.public { cx.local_def(parent); }
        });
        cx.table("safety").set(field_index, &[1]); // Safe
        cx.fact("mut_restriction", field_index, |cx| cx.opaque.emit_u8(0));
        cx.fact("generics_of", field_index, |cx| {
            cx.opaque.emit_u8(1); // Some(parent)
            cx.def(generic_parent);
            cx.opaque.emit_usize(parameters.len());
            cx.opaque.emit_raw_bytes(&[0; 5]);
        });
        cx.fact("explicit_clauses_of", field_index, |cx| {
            cx.opaque.emit_u8(1);
            cx.def(generic_parent);
            cx.opaque.emit_usize(0);
        });
        cx.fact("type_of", field_index, |cx| field_type(cx, &field.ty, parameters, inventory));
    }
    cx.array_fact("associated_item_or_field_def_ids", owner as usize, &fields, |cx, &field| cx.local_def(field));
    Ok(())
}

fn tuple_constructor(
    cx: &mut Context, owner: u32, ctor: u32, ordinal: usize, variant: u32,
    item: &NamedDefinition, fields: &[crate::RecordField], inventory: &[(u32, u64, &Record, u32)],
) {
    let (id, seed, record, parent) = inventory[ordinal];
    let i = ctor as usize;
    cx.fact("type_of", i, |cx| fn_type(cx, ctor, &record.parameters));
    let sig = cx.node(|cx| {
        cx.opaque.emit_usize(0);
        cx.opaque.emit_usize(fields.len() + 1);
        for f in fields { field_type(cx, &f.ty, &record.parameters, inventory); }
        record_type(cx, id, record, seed, parent);
        cx.opaque.emit_raw_bytes(&[66, 255]);
    });
    for target in [owner as usize, i] { cx.table("fn_sig").set_position(target, sig); }
    cx.array_fact("fn_arg_idents", i, fields, |cx, _| cx.opaque.emit_u8(0));
    cx.fact("codegen_fn_attrs", i, |cx| super::codegen_attrs(cx, false, None));
    cx.table("cross_crate_inlinable").set(i, &[1]);
    cx.fact("promoted_mir", i, |cx| cx.opaque.emit_usize(0));
    // Reification and const evaluation require actual bodies. The
    // same field order supplies the signature, arguments and moves.
    let output = crate::FieldType::Record(ordinal as u32,
        (0..record.parameters.len() as u32).map(crate::FieldType::Parameter).collect());
    let body = TransferBody::Constructor { item, fields, params: &record.parameters, output: &output, variant };
    cx.fact("optimized_mir", i, |cx| transfer_body(cx, ctor, &body, inventory, false));
    cx.fact("mir_for_ctfe", i, |cx| transfer_body(cx, ctor, &body, inventory, true));
}

enum TransferBody<'a> {
    Function(&'a crate::Template),
    Constructor {
        item: &'a NamedDefinition, fields: &'a [crate::RecordField], params: &'a [NamedDefinition],
        output: &'a crate::FieldType, variant: u32,
    },
}

/// Serialize the already checked move sequence using the pinned MIR schema.
fn transfer_body(cx: &mut Context, def: u32, body: &TransferBody<'_>, records: &[(u32, u64, &Record, u32)], ctfe: bool) {
    let (span, result, params, output, count) = match body {
        TransferBody::Function(t) => (t.definition.span, t.result_span, t.parameters.as_slice(), &t.output, t.inputs.len()),
        TransferBody::Constructor { item, fields, params, output, .. } => (item.span, item.name_span, *params, *output, fields.len()),
    };
    let info = |cx: &mut Context, s| { cx.span(s); cx.opaque.emit_u32(0); };
    let place = |cx: &mut Context, local| { cx.opaque.emit_u32(local); cx.opaque.emit_usize(0); };
    cx.opaque.emit_raw_bytes(&[1, 1]); // one block, one assignment
    info(cx, span);
    cx.opaque.emit_u8(0);
    place(cx, 0);
    if let TransferBody::Function(t) = body && t.projected {
        // The local is always the sole self parameter. rustc records
        // the instantiated field type on every ProjectionElem::Field.
        let projection = |cx: &mut Context, index, ty| {
            cx.opaque.emit_raw_bytes(&[1, 1, 1, 1]); // Move, local 1, one projection, Field
            cx.opaque.emit_u32(index);
            field_type(cx, ty, params, records);
        };
        if let [one] = t.moves.as_slice() {
            cx.opaque.emit_u8(0); // Use
            projection(cx, *one, output);
            cx.opaque.emit_u8(0);
        } else {
            let crate::FieldType::Tuple(items) = output else { unreachable!("checked field transfer") };
            cx.opaque.emit_raw_bytes(&[9, 1]); // Aggregate(Tuple)
            cx.opaque.emit_usize(items.len());
            for (&slot, item) in t.moves.iter().zip(items) { projection(cx, slot, item); }
        }
    } else if matches!(body, TransferBody::Function(t) if count == 1 && &t.inputs[0].2 == output) {
        cx.opaque.emit_raw_bytes(&[0, 1]); // Use(Move)
        place(cx, 1);
        cx.opaque.emit_u8(0);
    } else {
        cx.opaque.emit_u8(9); // Rvalue::Aggregate
        match output {
            crate::FieldType::Array(element, _) => {
                cx.opaque.emit_u8(0);
                field_type(cx, element, params, records);
            }
            crate::FieldType::Tuple(_) => cx.opaque.emit_u8(1),
            crate::FieldType::Record(owner, args) => {
                cx.opaque.emit_u8(2);
                cx.def(records[*owner as usize].0);
                cx.opaque.emit_u32(match body {
                    TransferBody::Constructor { variant, .. } => *variant,
                    TransferBody::Function(_) => 0,
                });
                cx.opaque.emit_usize(args.len());
                for ty in args {
                    cx.opaque.emit_u8(1);
                    field_type(cx, ty, params, records);
                }
                cx.opaque.emit_raw_bytes(&[0, 0]); // no annotation or active union field
            }
            _ => unreachable!("validated transfer output"),
        }
        cx.opaque.emit_usize(count);
        for index in 0..count {
            let slot = match body {
                TransferBody::Function(t) => t.moves[index],
                TransferBody::Constructor { .. } => index as u32,
            };
            cx.opaque.emit_u8(1); // Move
            place(cx, slot + 1);
        }
    }
    cx.opaque.emit_raw_bytes(&[0, 0, 1]); // no debug records, Some(terminator)
    info(cx, Span { lo: span.hi, ..span });
    cx.opaque.emit_raw_bytes(&[4, 0, 2, if ctfe { 1 } else { 2 }, 1, 0]); // return, normal block, Runtime(Optimized), pass, Item
    cx.def(def);
    cx.opaque.emit_raw_bytes(&[0, 1]); // not promoted, one source scope
    cx.span(span);
    cx.opaque.emit_raw_bytes(&[0, 0, 0, 0]); // no parent, inlining or coroutine
    cx.opaque.emit_usize(1 + count);
    let local = |cx: &mut Context, mutable: bool, ty, s| {
        cx.opaque.emit_u8(mutable as u8);
        field_type(cx, ty, params, records);
        cx.opaque.emit_u8(0);
        info(cx, s);
    };
    local(cx, true, output, result);
    match body {
        TransferBody::Function(t) => for (_, token, ty) in &t.inputs { local(cx, false, ty, *token); },
        TransferBody::Constructor { fields, .. } => for f in *fields { local(cx, false, &f.ty, f.definition.span); },
    }
    cx.opaque.emit_usize(0);
    cx.opaque.emit_usize(count);
    cx.opaque.emit_u8(0);
    if let TransferBody::Function(t) = body {
        cx.opaque.emit_usize(count);
        for (i, (name, token, _)) in t.inputs.iter().enumerate() {
            cx.symbol(name);
            info(cx, *token);
            cx.opaque.emit_raw_bytes(&[0, 0]);
            place(cx, i as u32 + 1);
            cx.opaque.emit_u8(1);
            cx.opaque.emit_u16(i as u16 + 1);
        }
    } else {
        cx.opaque.emit_usize(0);
    }
    cx.span(span);
    cx.opaque.emit_raw_bytes(&[1, 0, 1, 0, 1, 0, 0, 0, 0]); // empty required/mentioned, polymorphic
}

fn trait_header(cx: &mut Context, id: u32, name: Span, core: usize, meta_sized: usize) {
    let bound = |cx: &mut Context| {
        cx.opaque.emit_raw_bytes(&[0, 0, 0]);
        cx.opaque.emit_usize(core);
        cx.opaque.emit_usize(meta_sized);
        cx.opaque.emit_raw_bytes(&[1, 1]);
        self_type(cx);
        cx.opaque.emit_u8(0);
        cx.span(name);
    };
    cx.fact("generics_of", id as usize, |cx| {
        cx.opaque.emit_raw_bytes(&[0, 0, 1]);
        cx.symbol("Self");
        cx.def(id);
        cx.opaque.emit_raw_bytes(&[0, 0, 1, 0, 0, 1]);
        cx.def(id);
        cx.opaque.emit_raw_bytes(&[0, 1, 0, 0]);
    });
    cx.fact("trait_def", id as usize, |cx| {
        cx.def(id);
        cx.opaque.emit_raw_bytes(&[0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    });
    // The trait's Self type has no own lifetime bound. The associated
    // item's separate Self outlives clause does not define this default.
    cx.fact("object_lifetime_default", id as usize, |cx| cx.opaque.emit_u8(0));
    cx.fact("explicit_clauses_of", id as usize, |cx| {
        cx.opaque.emit_raw_bytes(&[0, 1]);
        bound(cx);
    });
    for table in ["explicit_super_clauses_of", "explicit_implied_clauses_of"] {
        cx.array_fact(table, id as usize, &[meta_sized], |cx, _| bound(cx));
    }
}

pub(super) fn encode_family(
    cx: &mut Context, sdk: &Sdk, root: u64, path_map: &mut HashTableOwned,
    children: &mut Vec<u32>, family: &ProjectionFamily,
) -> Result<(Array, Array), String> {
    let [sized, meta_sized] = sdk.core_size_traits.ok_or("authenticated core size trait identities are missing")?;
    let receiver = type_path_hash(root, &family.receiver.name);
    let trait_hash = type_path_hash(root, &family.family.name);
    let item_hash = type_path_hash(trait_hash, &family.item.name);
    let mut definitions = Vec::from([
        named(RECEIVER, 0, 2, receiver, &family.receiver),
        Definition { index: CONSTRUCTOR, parent: RECEIVER, key: 11, kind: 37,
            hash: unit_constructor_hash(receiver), name: None, span: family.receiver.span,
            ident_span: Some(family.receiver.name_span) },
        named(FAMILY, 0, 6, trait_hash, &family.family),
        named(ITEM, FAMILY, 10, item_hash, &family.item),
        lifetime(DECLARATION_LIFETIME, ITEM, &family.lifetime, family.lifetime_span, lifetime_path_hash(item_hash, &family.lifetime)),
    ]);
    if let Some(implementation) = &family.implementation {
        let impl_hash = sole_impl_hash(root);
        let assignment = type_path_hash(impl_hash, &implementation.item.name);
        definitions.extend([
            Definition { index: IMPLEMENTATION, parent: 0, key: 1, kind: 26,
                hash: impl_hash, name: None, span: implementation.span, ident_span: None },
            named(ASSIGNMENT, IMPLEMENTATION, 10, assignment, &implementation.item),
            lifetime(ASSIGNMENT_LIFETIME, ASSIGNMENT, &implementation.lifetime, implementation.lifetime_span,
                lifetime_path_hash(assignment, &implementation.lifetime)),
        ]);
    }
    for definition in &definitions {
        if path_map.insert(&definition.hash, &definition.index).is_some() {
            return Err("metadata projection definition path hash collision".into());
        }
        definition.write(cx);
    }
    for index in [RECEIVER, FAMILY].into_iter().chain(family.implementation.iter().map(|_| IMPLEMENTATION)) {
        cx.fact("expn_that_defined", index as usize, |cx| {
            cx.opaque.emit_u32(0);
            cx.opaque.emit_u32(0);
        });
    }
    children.extend([RECEIVER, CONSTRUCTOR, FAMILY]);
    for index in [RECEIVER, CONSTRUCTOR, FAMILY, ITEM] { public(cx, index); }
    // Fingerprint::to_smaller_hash used by TyCtxt::repr_options_of, with
    // the default Cargo request's absent layout randomization override.
    let seed = root.wrapping_mul(3).wrapping_add(receiver);
    for index in [RECEIVER, CONSTRUCTOR] {
        cx.fact("generics_of", index as usize, empty_generics);
        cx.fact("explicit_clauses_of", index as usize, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        cx.fact("type_of", index as usize, |cx| unit_type(cx, &family.receiver.name, seed));
        cx.array_fact::<()>("variances_of", index as usize, &[], |_, _| unreachable!());
    }
    cx.fact("repr_options", RECEIVER as usize, |cx| default_repr(cx, seed));
    cx.fact("params_in_repr", RECEIVER as usize, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
    cx.fact("variant_data", RECEIVER as usize, |cx| {
        cx.opaque.emit_raw_bytes(&[0, 1, 0, 1, 1]);
        cx.local_def(CONSTRUCTOR);
        cx.opaque.emit_u8(0);
    });
    cx.array_fact::<()>("associated_item_or_field_def_ids", RECEIVER as usize, &[], |_, _| unreachable!());
    cx.array_fact("associated_item_or_field_def_ids", FAMILY as usize, &[ITEM], |cx, id| cx.local_def(*id));
    cx.array_fact("module_children_non_reexports", FAMILY as usize, &[ITEM], |cx, id| cx.local_def(*id));
    trait_header(cx, FAMILY, family.family.name_span, 1, meta_sized);

    cx.fact("assoc_container", ITEM as usize, |cx| cx.opaque.emit_u8(0));
    cx.table("defaultness").set(ITEM as usize, &[1]);
    cx.fact("generics_of", ITEM as usize, |cx| lifetime_generics(cx, FAMILY, DECLARATION_LIFETIME, 1, &family.lifetime));
    cx.fact("explicit_clauses_of", ITEM as usize, |cx| {
        cx.opaque.emit_u8(1);
        cx.def(FAMILY);
        cx.opaque.emit_raw_bytes(&[1, 0, 0, 2]);
        self_type(cx);
        early_region(cx, 1, &family.lifetime);
        cx.span(family.item.span);
    });
    for table in ["explicit_item_bounds", "explicit_item_self_bounds"] {
        cx.array_fact(table, ITEM as usize, &[sized], |cx, &bound| size_bound(cx, bound, family));
    }

    let traits = cx.array(&[FAMILY], |cx, id| cx.local_def(*id));
    let Some(implementation) = &family.implementation else { return Ok((traits, Array::EMPTY)); };
    public(cx, ASSIGNMENT);
    cx.fact("generics_of", IMPLEMENTATION as usize, empty_generics);
    cx.fact("explicit_clauses_of", IMPLEMENTATION as usize, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
    cx.fact("type_of", IMPLEMENTATION as usize, |cx| unit_type(cx, &family.receiver.name, seed));
    cx.fact("impl_trait_header", IMPLEMENTATION as usize, |cx| {
        cx.def(FAMILY);
        cx.opaque.emit_raw_bytes(&[1, 1]);
        unit_type(cx, &family.receiver.name, seed);
        cx.opaque.emit_raw_bytes(&[0, 1, 1]);
    });
    cx.array_fact("associated_item_or_field_def_ids", IMPLEMENTATION as usize, &[ASSIGNMENT], |cx, id| cx.local_def(*id));
    cx.fact("assoc_container", ASSIGNMENT as usize, |cx| {
        cx.opaque.emit_raw_bytes(&[2, 0]); // TraitImpl(Ok(parent trait item))
        cx.def(ITEM);
    });
    cx.fact("generics_of", ASSIGNMENT as usize, |cx| {
        lifetime_generics(cx, IMPLEMENTATION, ASSIGNMENT_LIFETIME, 0, &implementation.lifetime);
    });
    cx.fact("explicit_clauses_of", ASSIGNMENT as usize, |cx| {
        cx.opaque.emit_u8(1);
        cx.def(IMPLEMENTATION);
        if let Some(span) = implementation.receiver_outlives {
            cx.opaque.emit_raw_bytes(&[1, 0, 0, 2]);
            unit_type(cx, &family.receiver.name, seed);
            early_region(cx, 0, &implementation.lifetime);
            cx.span(span);
        } else {
            cx.opaque.emit_usize(0);
        }
    });
    cx.fact("type_of", ASSIGNMENT as usize, |cx| {
        cx.opaque.emit_u8(12);
        early_region(cx, 0, &implementation.lifetime);
        match implementation.referent {
            ProjectionReferent::Bool => cx.opaque.emit_u8(0),
            ProjectionReferent::Char => cx.opaque.emit_u8(1),
            ProjectionReferent::Integer(kind) => cx.opaque.emit_raw_bytes(&kind.metadata_tags()),
            ProjectionReferent::Str => cx.opaque.emit_u8(7),
            ProjectionReferent::IntegerSlice(element) => {
                cx.opaque.emit_u8(10);
                cx.opaque.emit_raw_bytes(&element.metadata_tags());
            }
        }
        cx.opaque.emit_u8(0);
    });
    let candidates = cx.array(&[IMPLEMENTATION], |cx, id| {
        cx.local_def(*id);
        cx.opaque.emit_raw_bytes(&[1, 5]); // Some(SimplifiedType::Adt)
        cx.def(RECEIVER);
    });
    let impls = cx.array(&[FAMILY], |cx, id| {
        cx.def(*id);
        cx.array_ref(candidates);
    });
    Ok((traits, impls))
}
