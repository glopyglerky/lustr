// Copyright the Rust Project Developers. Licensed under MIT OR Apache-2.0.
// Original metadata v12 serialization algorithms, adapted to completed native
// facts. The exact upstream functions and every semantic cut are recorded in
// source-slices.json. There is no TyCtxt, HIR synthesis, or analysis callback.
use alloc::{borrow::{Cow, ToOwned}, collections::{BTreeMap, BTreeSet}, string::String, vec::Vec};
use core::hash::{Hash, Hasher};

use md5::{Digest, Md5};
use twox_hash::XxHash3_128;

use crate::identity::{function_path_hash, impl_path_hash, stable_crate_id};
use crate::table::{Table, TableBuilder};
use crate::upstream::codec::Encoder;
use crate::upstream::mem_encoder::MemEncoder;
use crate::upstream::schema::{DOC_COMMENT, METADATA_HEADER, ROOT_FIELDS, TABLE_FIELDS};
use crate::{Encoded, Input, Sdk, Span, SymbolMapping};
#[path = "encode_projection.rs"]
mod projection;

// Ordinal from the pinned rustc_attr_ir language_item_table.
const EH_PERSONALITY_LANG_ITEM: u8 = 151;

#[derive(Clone, Copy)]
struct Array { position: usize, len: usize }
impl Array {
    const EMPTY: Self = Self { position: 1, len: 0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LazyState { NoNode, NodeStart(usize), Previous(usize) }

struct Context {
    opaque: MemEncoder,
    lazy_state: LazyState,
    symbols: BTreeMap<String, usize>,
    spans: BTreeMap<Span, usize>,
    tables: Vec<TableBuilder>,
    normalized_positions: Vec<Vec<(u32, u32)>>,
}

impl Context {
    fn empty() -> Self {
        Self { opaque: MemEncoder::new(), lazy_state: LazyState::NoNode,
            symbols: BTreeMap::new(), spans: BTreeMap::new(), tables: Vec::new(), normalized_positions: Vec::new() }
    }
    fn new(normalized_positions: Vec<Vec<(u32, u32)>>) -> Self {
        Self { tables: TABLE_FIELDS.iter().map(|_| TableBuilder::default()).collect(),
            normalized_positions, ..Self::empty() }
    }
    fn metadata_header(&mut self, sdk: &Sdk) {
        self.opaque.emit_raw_bytes(METADATA_HEADER);
        self.opaque.emit_raw_bytes(&[0; 32]); // root, unhashed root, SVH; filled after encoding.
        self.opaque.emit_str(&format!("rustc {}", sdk.cfg_version));
    }
    fn crate_header(&mut self, name: &str, is_stub: bool, target: crate::MetadataTarget) {
        self.opaque.emit_u8(0); self.opaque.emit_str(target.triple()); // TargetTuple
        self.symbol(name); self.opaque.emit_bool(false); self.opaque.emit_bool(is_stub);
    }
    fn table(&mut self, field: &str) -> &mut TableBuilder {
        let index = TABLE_FIELDS.iter().position(|&name| name == field).expect("original table field");
        &mut self.tables[index]
    }
    fn node(&mut self, encode: impl FnOnce(&mut Self)) -> usize {
        let pos = self.opaque.position();
        assert_ne!(pos, 0);
        assert_eq!(self.lazy_state, LazyState::NoNode);
        self.lazy_state = LazyState::NodeStart(pos);
        encode(self);
        self.lazy_state = LazyState::NoNode;
        assert!(pos <= self.opaque.position());
        pos
    }
    fn array<T>(&mut self, values: &[T], mut encode: impl FnMut(&mut Self, &T)) -> Array {
        let position = self.node(|cx| for value in values { encode(cx, value); });
        Array { position, len: values.len() }
    }
    // rustc_metadata::EncodeContext::emit_lazy_distance, with positions already
    // checked nonzero at node construction. The original ordering is enforced.
    fn distance(&mut self, pos: usize) {
        let distance = match self.lazy_state {
            LazyState::NoNode => panic!("metadata lazy reference outside a node"),
            LazyState::NodeStart(start) => { assert!(pos <= start); start - pos }
            LazyState::Previous(last) => { assert!(last <= pos); pos - last }
        };
        self.lazy_state = LazyState::Previous(pos);
        self.opaque.emit_usize(distance);
    }
    fn array_ref(&mut self, value: Array) {
        self.opaque.emit_usize(value.len);
        if value.len != 0 { self.distance(value.position); }
    }
    fn table_ref(&mut self, value: Table) {
        self.opaque.emit_usize(value.width_and_sparse);
        self.opaque.emit_usize(value.len);
        self.distance(value.position);
    }
    fn symbol(&mut self, value: &str) {
        // The native symbol adapter has no predefined Rust interner IDs. It
        // uses the original string/offset arms, preserving symbol contents.
        if let Some(&position) = self.symbols.get(value) {
            self.opaque.emit_u8(1); // SYMBOL_OFFSET
            self.opaque.emit_usize(position);
        } else {
            self.opaque.emit_u8(0); // SYMBOL_STR
            let position = self.opaque.position();
            self.symbols.insert(value.to_owned(), position);
            self.opaque.emit_str(value);
        }
    }
    fn span(&mut self, span: Span) {
        // SourceFile::normalized_byte_pos maps the native offsets in the
        // original file to the coordinates serialized in Rust metadata.
        let positions = &self.normalized_positions[span.file as usize];
        let offset = |original| {
            let count = positions.partition_point(|&(pos, diff)| pos + diff <= original);
            original - count.checked_sub(1).map_or(0, |index| positions[index].1)
        };
        let span = Span { lo: offset(span.lo), hi: offset(span.hi), ..span };
        if let Some(&last) = self.spans.get(&span) {
            let offset = self.opaque.position() - last;
            let relative = offset < last;
            let value = if relative { offset } else { last };
            let bytes = (usize::BITS - value.leading_zeros()).div_ceil(8) as usize;
            self.opaque.emit_u8(3 | (if relative { 4 } else { 0 }) | ((bytes as u8) << 3));
            self.opaque.write_with(|out| { *out = value.to_le_bytes(); bytes });
        } else {
            self.spans.insert(span, self.opaque.position());
            if span.lo == 0 && span.hi == 0 {
                self.opaque.emit_u8(2 | 4); // Partial, root context, length zero.
                return;
            }
            let len = span.hi - span.lo;
            self.opaque.emit_u8(4 | ((len.min(31) as u8) << 3)); // Local/root.
            self.opaque.emit_u32(span.lo);
            if len >= 31 { self.opaque.emit_u32(len); }
            self.opaque.emit_u32(span.file);
        }
    }
    fn doc_comments(&mut self, index: usize, docs: &[crate::DocComment]) {
        self.attributes(index, docs, None);
    }
    fn attributes(&mut self, index: usize, docs: &[crate::DocComment], must_use: Option<Span>) {
        let position = self.node(|cx| {
            let write_mark = |cx: &mut Self, span| {
                cx.opaque.emit_raw_bytes(&[0, crate::upstream::schema::MUST_USE]);
                cx.span(span);
                cx.opaque.emit_u8(0); // No custom reason.
            };
            let mut pending = must_use;
            for doc in docs {
                if let Some(mark) = pending && mark.lo < doc.span.lo {
                    write_mark(cx, mark);
                    pending = None;
                }
                cx.opaque.emit_raw_bytes(&[0, DOC_COMMENT, 0, 0, u8::from(doc.block)]);
                cx.span(doc.span);
                cx.symbol(&doc.text);
            }
            if let Some(mark) = pending { write_mark(cx, mark); }
        });
        self.table("attributes").set_array(index, position, docs.len() + usize::from(must_use.is_some()));
    }
    fn local_def(&mut self, index: u32) { self.opaque.emit_u32(index); }
    fn def(&mut self, index: u32) { self.opaque.emit_u32(0); self.local_def(index); }
    fn fact(&mut self, field: &str, index: usize, encode: impl FnOnce(&mut Self)) {
        let position = self.node(encode);
        self.table(field).set_position(index, position);
    }
    fn array_fact<T>(&mut self, field: &str, index: usize, values: &[T], encode: impl FnMut(&mut Self, &T)) {
        let array = self.array(values, encode);
        self.table(field).set_array(index, array.position, array.len);
    }
}

pub(crate) fn encode(
    input: &Input<'_>, sdk: &Sdk, link: bool, family: Option<&crate::ProjectionFamily>,
) -> Result<Encoded, String> {
    let stable_id = stable_crate_id(input.crate_name, input.metadata, &sdk.cfg_version);
    let mut path_map = crate::upstream::odht_writer::HashTableOwned::default();
    path_map.insert(&stable_id, &0);
    let emitted: BTreeMap<_, _> = input.emitted.iter().map(|i| (i.definition, &i.symbol)).collect();
    let mut definitions = Vec::with_capacity(input.functions.len());
    let mut mappings = Vec::with_capacity(input.emitted.len());
    let first_function = if family.is_some() { projection::FIRST_FUNCTION } else { 1 };
    let first_record = first_function + input.functions.len() as u32;
    let mut next_id = first_record;
    let mut owners = BTreeMap::new();
    for record in input.records {
        owners.insert((record.definition.span.file, &record.definition.name), (next_id, record));
        next_id += record.width() as u32;
    }
    let mut templates = Vec::with_capacity(input.templates.len());
    for t in input.templates {
        templates.push((t, next_id));
        next_id += 1 + (t.parameters.len() - t.inherited) as u32;
    }
    let first_alias = next_id;
    next_id += input.aliases.len() as u32;
    let mut inherent = BTreeMap::new();
    let mut impl_counts = alloc::vec![0u32; input.modules.len() + 1];
    // Allocate trait declarations, requirements and impl blocks before
    // assigning method paths. The serializer consumes these same IDs.
    let mut traits = Vec::with_capacity(input.traits.len());
    let mut trait_impls = BTreeMap::new();
    for t in input.traits {
        let id = next_id;
        next_id += 1 + t.methods.len() as u32;
        traits.push((id, t));
        for &(subject, span) in &t.implementations {
            let ordinal = impl_counts[0];
            impl_counts[0] += 1;
            trait_impls.insert(span, projection::TraitImpl { id: next_id, ordinal, subject, declaration: id,
                family: t, methods: Vec::with_capacity(t.methods.len()) });
            next_id += 1;
        }
    }
    let mut owner_impls = BTreeMap::<u32, Vec<u32>>::new();
    // A single source-ordered impl inventory covers both emitted methods
    // and generic bodies. Definitions cannot be grouped by codegen class:
    // mixed impls must have a single DefKey and a single list of items.
    let mut groups = BTreeMap::new();
    for ((name, span), lo, index, parameters) in input.functions.iter().enumerate().filter_map(|(i, f)|
        Some((f.receiver.as_ref()?, f.span.lo, first_function + i as u32, &[][..])))
        .chain(templates.iter().filter_map(|(t, id)| Some((t.implementation.as_ref()?, t.definition.span.lo, *id, &t.parameters[..t.inherited])))) {
        if trait_impls.contains_key(span) { continue; }
        let group = groups.entry((span.file, span.lo)).or_insert((name, *span, parameters, Vec::new()));
        if group.0 != name || group.1 != *span || group.2 != parameters {
            return Err("conflicting inherent impl owners or substitutions".into());
        }
        group.3.push((lo, index));
    }
    for (key, (name, span, parameters, mut methods)) in groups {
        let &(owner, record) = owners.get(&(span.file, name)).ok_or("missing inherent impl record")?;
        let scope = span.file.checked_sub(1).map_or(stable_id, |slot|
            crate::identity::type_path_hash(stable_id, &input.modules[slot as usize].definition.name));
        let ordinal = impl_counts[span.file as usize];
        impl_counts[span.file as usize] += 1;
        let id = next_id;
        next_id += 1 + parameters.len() as u32;
        owner_impls.entry(owner).or_default().push(id);
        methods.sort_unstable();
        inherent.insert(key, projection::Inherent { id, owner, ordinal, scope, record, span, parameters,
            methods: methods.into_iter().map(|(_, id)| id).collect() });
    }
    let mut children = Vec::new();
    let mut members = alloc::vec![Vec::new(); input.modules.len()];
    // File modules have a type namespace DefKey. Both the function's
    // DefPathHash and its v0 symbol descend from that same module.
    for (n, function) in input.functions.iter().enumerate() {
        let index = first_function + n as u32;
        let mut receiver = None;
        let module = function.module.map(|slot| input.modules[slot as usize].definition.name.as_str());
        let scope = module.map_or(stable_id, |name| crate::identity::type_path_hash(stable_id, name));
        let mut trait_symbol = None;
        let parent = if let Some((name, span)) = &function.receiver && let Some(imp) = trait_impls.get_mut(span) {
            imp.methods.push(index);
            if link {
                let primitive = match imp.subject {
                    crate::TraitSubject::Scalar(kind) => Some(kind),
                    crate::TraitSubject::Record(_) => None,
                };
                trait_symbol = Some(crate::identity::trait_symbol(&function.name, input.crate_name, stable_id,
                    &imp.family.definition.name, name, imp.ordinal, primitive));
            }
            impl_path_hash(scope, imp.ordinal)
        } else if let Some((name, span)) = &function.receiver {
            let implementation = &inherent[&(span.file, span.lo)];
            receiver = Some((name.as_str(), implementation.ordinal));
            impl_path_hash(scope, implementation.ordinal)
        } else {
            if let Some(slot) = function.module { members[slot as usize].push(index); }
            else { children.push(index); }
            scope
        };
        let hash = function_path_hash(parent, &function.name);
        if path_map.insert(&hash, &index).is_some() {
            return Err("metadata DefPathHash collision; the original definition allocation cannot continue".into());
        }
        definitions.push((index, hash));
        if link {
            mappings.push(SymbolMapping { no_mangle: function.no_mangle, definition: function.definition, rust_def_index: index,
                rust_def_path_hash: hash, native_symbol: emitted[&function.definition].clone(),
                rust_symbol: if function.no_mangle { function.name.clone() } else { trait_symbol.unwrap_or_else(|| crate::identity::nested_value_symbol(&function.name, input.crate_name, stable_id, receiver, module)) }, public: function.public });
        }
    }

    let first_module = next_id + (input.constants.len() + input.reexports.len()) as u32;
    let sources = core::iter::once((input.source_path, input.source))
        .chain(input.modules.iter().map(|module| (module.path, module.source)));
    let (files, normalized_positions): (Vec<_>, Vec<_>) = sources.map(|(path, source)| {
        let (normalized, positions) = normalize_source(source);
        ((path, source, normalized), positions)
    }).unzip();
    let mut cx = Context::new(normalized_positions);
    cx.metadata_header(sdk);

    let dependencies = cx.array(&sdk.dependencies, |cx, dep| {
        cx.symbol(&dep.name);
        cx.opaque.emit_raw_bytes(&dep.hash);
        cx.opaque.emit_bool(dep.host_hash.is_some());
        if let Some(hash) = dep.host_hash { cx.opaque.emit_raw_bytes(&hash); }
        cx.opaque.emit_u8(dep.kind);
        cx.opaque.emit_bool(dep.is_private);
    });
    // The pinned weak-lang-item check records EhPersonality when neither
    // the completed crate nor its dependencies define it. The admitted leaf
    // has no lang attributes and its pinned core/builtins pair has no provider.
    // This metadata fact is independent of whether the request emits code.
    let missing_lang_items = if sdk.standard { Array::EMPTY } else {
        cx.array(&[EH_PERSONALITY_LANG_ITEM], |cx, &item| cx.opaque.emit_u8(item))
    };

    // Deterministic original definitions: crate root plus every completed local
    // declaration, including private functions. The same mapping drives the
    // object symbol rewrite and the export query specialization below.
    cx.table("def_path_hashes").set(0, &stable_id.to_le_bytes());
    cx.fact("def_keys", 0, |cx| {
        cx.opaque.emit_u8(0); // parent: None
        cx.opaque.emit_u8(0); // DefPathData::CrateRoot
        cx.opaque.emit_u32(0);
    });
    for (function, &(index, hash)) in input.functions.iter().zip(&definitions) {
        let index = index as usize;
        cx.table("def_path_hashes").set(index, &hash.to_le_bytes());
        cx.fact("def_keys", index, |cx| {
            cx.opaque.emit_u8(1);
            cx.local_def(function.receiver.as_ref().map_or_else(
                || function.module.map_or(0, |slot| first_module + slot), |(_, span)| trait_impls.get(span)
                    .map_or_else(|| inherent[&(span.file, span.lo)].id, |imp| imp.id)));
            cx.opaque.emit_u8(6); // Original DefPathData::ValueNs
            cx.symbol(&function.name);
            cx.opaque.emit_u32(0);
        });
    }
    for (owner, ids) in owner_impls {
        cx.array_fact("inherent_impls", owner as usize, &ids, |cx, id| cx.local_def(*id));
    }
    for implementation in inherent.values() {
        implementation.write(&mut cx, sdk, stable_id, first_module, &mut path_map)?;
    }
    let (traits, impls) = if let Some(family) = family {
        projection::encode_family(&mut cx, sdk, stable_id, &mut path_map, &mut children, family)?
    } else if !input.records.is_empty() || !templates.is_empty() || !input.traits.is_empty() {
        projection::encode_records(&mut cx, stable_id, &mut path_map, &mut children,
            first_record, input.records, sdk, first_module, input.modules, &mut members, &templates,
            &traits, &trait_impls, &inherent)?
    } else {
        (Array::EMPTY, Array::EMPTY)
    };
    for (ordinal, alias) in input.aliases.iter().enumerate() {
        let def = first_alias + ordinal as u32;
        let i = def as usize;
        let item = &alias.definition;
        let hash = crate::identity::type_path_hash(stable_id, &item.name);
        if path_map.insert(&hash, &def).is_some() { return Err("duplicate type alias identity".into()); }
        children.push(def);
        cx.table("def_path_hashes").set(i, &hash.to_le_bytes());
        cx.table("def_kind").set(i, &[7]); // TyAlias
        cx.fact("def_keys", i, |cx| {
            cx.opaque.emit_raw_bytes(&[1, 0, 5]); // root TypeNs
            cx.symbol(&item.name);
            cx.opaque.emit_u32(0);
        });
        cx.fact("def_span", i, |cx| cx.span(item.span));
        cx.fact("def_ident_span", i, |cx| cx.span(item.name_span));
        cx.fact("visibility", i, |cx| {
            if alias.public { cx.opaque.emit_u8(0); } else { cx.opaque.emit_raw_bytes(&[1, 0]); }
        });
        cx.fact("expn_that_defined", i, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        cx.doc_comments(i, &alias.docs);
        cx.fact("generics_of", i, |cx| cx.opaque.emit_raw_bytes(&[0; 7]));
        cx.fact("explicit_clauses_of", i, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        cx.fact("type_of", i, |cx| cx.opaque.emit_raw_bytes(alias.ty.metadata_tags()));
    }
    // Constants use the original value namespace and a zero-argument
    // CTFE body. They have no runtime symbol, codegen unit or archive member.
    for (ordinal, constant) in input.constants.iter().enumerate() {
        let index = next_id + ordinal as u32;
        let item = &constant.definition;
        let (parent, owner) = match item.span.file.checked_sub(1) {
            Some(slot) => {
                let module = &input.modules[slot as usize];
                members[slot as usize].push(index);
                (first_module + slot, crate::identity::type_path_hash(stable_id, &module.definition.name))
            }
            None => {
                children.push(index);
                (0, stable_id)
            }
        };
        let hash = function_path_hash(owner, &item.name);
        if path_map.insert(&hash, &index).is_some() {
            return Err("metadata constant DefPathHash collision".into());
        }
        let i = index as usize;
        cx.table("def_path_hashes").set(i, &hash.to_le_bytes());
        cx.fact("def_keys", i, |cx| {
            cx.opaque.emit_u8(1); cx.local_def(parent);
            cx.opaque.emit_u8(6); cx.symbol(&item.name); cx.opaque.emit_u32(0);
        });
        cx.table("def_kind").set(i, &[13]); // DefKind::Const in pinned table.rs
        cx.fact("def_span", i, |cx| cx.span(item.span));
        cx.fact("def_ident_span", i, |cx| cx.span(item.name_span));
        // A privacy diagnostic can query attributes of an inaccessible definition.
        // Even an empty list must be present in the metadata table.
        cx.doc_comments(i, &constant.docs);
        // rustc_middle::mir::ConstQualifs. The value was admitted only
        // after checking primitive type, canonical bits and Qualif::NONE.
        // No interior mutability, drop, non-const drop or error taint.
        cx.fact("mir_const_qualif", i, |cx| cx.opaque.emit_raw_bytes(&[0; 4]));
        cx.fact("visibility", i, |cx| {
            cx.opaque.emit_u8(if constant.public { 0 } else { 1 });
            if !constant.public { cx.local_def(parent); }
        });
        cx.fact("generics_of", i, |cx| cx.opaque.emit_raw_bytes(&[0; 7]));
        cx.fact("explicit_clauses_of", i, |cx| cx.opaque.emit_raw_bytes(&[0; 2]));
        let length = match &constant.bits {
            crate::ConstantBits::Scalar(_) => None,
            crate::ConstantBits::Array(xs) => Some(xs.len()),
        };
        cx.fact("type_of", i, |cx| constant_type(cx, constant.ty, length));
        cx.fact("const_conditions", i, |cx| cx.opaque.emit_raw_bytes(&[0; 2]));
        cx.fact("promoted_mir", i, |cx| cx.opaque.emit_usize(0));
        cx.fact("mir_for_ctfe", i, |cx| {
            let scalar;
            let program = match &constant.bits {
                crate::ConstantBits::Scalar(bits) => {
                    scalar = crate::ScalarBody::Expression(vec![crate::ScalarStep::Literal(constant.ty, *bits)]);
                    Initializer::Scalar(&scalar)
                }
                crate::ConstantBits::Array(xs) => Initializer::Array(xs),
            };
            const_body(cx, index, item.span, &[], constant.ty, program, constant.value_span, constant.type_span);
        });
    }
    // A public use is a distinct definition, not another function or
    // symbol. ModChild.res references the original definition. Its
    // reexport chain points to the use declaration itself.
    if !input.reexports.is_empty() {
        let public: BTreeMap<_, _> = input.functions.iter().zip(&definitions)
            .filter(|(f, _)| f.public && f.receiver.is_none())
            .map(|(f, &(index, _))| (f.definition, index))
            .chain(templates.iter().filter(|(t, _)| t.implementation.is_none()).map(|&(t, index)| (t.id, index))).collect();
        let first_const = next_id;
        let first_use = first_const + input.constants.len() as u32;
        let mut exports = Vec::with_capacity(input.reexports.len());
        for (ordinal, reexport) in input.reexports.iter().enumerate() {
            let (kind, krate, target) = match reexport.target {
                crate::ExportTarget::Function(id) => (11, 0, *public.get(&id).ok_or("reexported function is not public")?),
                crate::ExportTarget::Alias(slot) if input.aliases.get(slot).is_some_and(|a| a.public) =>
                    (6, 0, first_alias + slot as u32),
                crate::ExportTarget::Alias(_) => return Err("unavailable type alias reexport".into()),
                crate::ExportTarget::Constant(slot) if input.constants.get(slot).is_some_and(|c| c.public) => (12, 0, first_const + slot as u32),
                crate::ExportTarget::ImportedItem(id) => {
                    let &(kind, krate, target) = sdk.dependency_items.get(&id).ok_or("missing public dependency definition")?;
                    (kind as u8, krate, target)
                }
                crate::ExportTarget::Record(slot) => {
                    let record = input.records.get(slot).ok_or("reexported record is absent")?;
                    (if record.variants.is_some() { 3 } else { 1 }, 0, owners[&(record.definition.span.file, &record.definition.name)].0)
                }
                _ => return Err("reexported constant is absent".into()),
            };
            let item = &reexport.definition;
            let index = first_use + ordinal as u32;
            let hash = crate::identity::use_path_hash(stable_id, ordinal as u32);
            if path_map.insert(&hash, &index).is_some() { return Err("duplicate use path".into()); }
            let i = index as usize;
            cx.table("def_path_hashes").set(i, &hash.to_le_bytes());
            cx.table("def_kind").set(i, &[18]);
            cx.fact("def_keys", i, |cx| {
                cx.opaque.emit_u8(1);
                cx.local_def(0);
                cx.opaque.emit_u8(3);
                cx.opaque.emit_u32(ordinal as u32);
            });
            cx.fact("def_span", i, |cx| cx.span(item.span));
            cx.fact("def_ident_span", i, |cx| cx.span(item.name_span));
            cx.fact("visibility", i, |cx| cx.opaque.emit_u8(0));
            cx.fact("expn_that_defined", i, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
            exports.push((item, kind, krate, target, index));
        }
        cx.array_fact("module_children_reexports", 0, &exports, |cx, &(item, kind, krate, target, index)| {
            cx.symbol(&item.name);
            cx.span(item.name_span);
            cx.opaque.emit_u8(0); // Res::Def
            cx.opaque.emit_u8(kind);
            cx.opaque.emit_u32(krate);
            cx.local_def(target);
            cx.opaque.emit_u8(0); // Public
            cx.opaque.emit_usize(1);
            cx.opaque.emit_u8(0); // Reexport::Single
            cx.def(index);
        });
    }
    for (slot, module) in input.modules.iter().enumerate() {
        let id = first_module + slot as u32;
        let index = id as usize;
        let item = &module.definition;
        let hash = crate::identity::type_path_hash(stable_id, &item.name);
        if path_map.insert(&hash, &id).is_some() { return Err("duplicate module identity".into()); }
        children.push(id);
        cx.table("def_kind").set(index, &[1]);
        cx.table("def_path_hashes").set(index, &hash.to_le_bytes());
        cx.fact("def_keys", index, |cx| {
            cx.opaque.emit_raw_bytes(&[1, 0, 5]);
            cx.symbol(&item.name);
            cx.opaque.emit_u32(0);
        });
        cx.fact("visibility", index, |cx| {
            if module.public { cx.opaque.emit_u8(0); } else { cx.opaque.emit_raw_bytes(&[1, 0]); }
        });
        cx.fact("expn_that_defined", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        cx.fact("def_span", index, |cx| cx.span(item.span));
        cx.fact("def_ident_span", index, |cx| cx.span(item.name_span));
        cx.array_fact::<()>("attributes", index, &[], |_, _| unreachable!());
        cx.array_fact("module_children_non_reexports", index, &members[slot], |cx, &id| cx.local_def(id));
    }
    cx.array_fact("module_children_non_reexports", 0, &children, |cx, &id| cx.local_def(id));
    cx.table("def_kind").set(0, &[1]); // FixedSizeEncoding: Mod + 1.
    cx.fact("def_span", 0, |cx| cx.span(input.root_span));
    cx.array_fact::<()>("attributes", 0, &[], |_, _| unreachable!());
    cx.fact("visibility", 0, |cx| cx.opaque.emit_u8(0));
    cx.fact("expn_that_defined", 0, |cx| { cx.opaque.emit_u32(0); cx.opaque.emit_u32(0); });

    for (function, &(def_index, _)) in input.functions.iter().zip(&definitions) {
        let index = def_index as usize;
        let implementation = function.receiver.as_ref().and_then(|(_, span)| inherent.get(&(span.file, span.lo)));
        let trait_impl = function.receiver.as_ref().and_then(|(_, span)| trait_impls.get(span));
        let parent = implementation.map(|i| i.id).or_else(|| trait_impl.map(|i| i.id));
        if let Some(imp) = trait_impl {
            let slot = imp.family.methods.iter().position(|m| m.definition.name == function.name)
                .ok_or("trait method declaration absent")?;
            cx.fact("assoc_container", index, |cx| {
                cx.opaque.emit_raw_bytes(&[2, 0]); // TraitImpl(Ok(item))
                cx.def(imp.declaration + 1 + slot as u32);
            });
        } else if implementation.is_some() {
            cx.fact("assoc_container", index, |cx| cx.opaque.emit_u8(1)); // InherentImpl
            cx.fact("expn_that_defined", index, |cx| cx.opaque.emit_raw_bytes(&[0, 0]));
        }
        cx.table("def_kind").set(index, &[if parent.is_some() { 15 } else { 12 }]);
        cx.fact("def_span", index, |cx| cx.span(function.span));
        cx.fact("def_ident_span", index, |cx| cx.span(function.name_span));
        // Rust retains source doc comments for downstream exported definitions.
        let docs = if function.public { function.docs.as_slice() } else { &[] };
        cx.doc_comments(index, docs);
        cx.fact("visibility", index, |cx| {
            cx.opaque.emit_u8(if function.public { 0 } else { 1 });
            if !function.public { cx.local_def(function.module.map_or(0, |slot| first_module + slot)); }
        });
        cx.fact("codegen_fn_attrs", index, |cx| codegen_attrs(cx, function.inline_never, function.no_mangle.then_some(function.name.as_str())));
        cx.array_fact::<()>("variances_of", index, &[], |_, _| unreachable!());
        let binders = function.parameters.iter().filter(|p| p.ty.borrowed()).count();
        // The same binder wraps FnSig and FnDef in the pinned type IR.
        // BrAnon has no DefId. No fabricated lifetime declaration is needed.
        let bound_vars = |cx: &mut Context| {
            cx.opaque.emit_usize(binders);
            for _ in 0..binders { cx.opaque.emit_raw_bytes(&[1, 0]); }
        };
        cx.fact("fn_sig", index, |cx| {
            bound_vars(cx);
            cx.opaque.emit_usize(function.parameters.len() + 1);
            let mut region = 0;
            for (slot, param) in function.parameters.iter().enumerate() {
                if param.ty.borrowed() {
                    // Ref, ReBound(INNERMOST, BoundVar, BrAnon).
                    cx.opaque.emit_raw_bytes(&[12, 1, 0, 0]);
                    cx.opaque.emit_usize(region);
                    region += 1;
                    cx.opaque.emit_u8(0);
                }
                if let Some(owner) = implementation.filter(|_| slot == 0) {
                    owner.self_type(cx, stable_id, first_module);
                } else if slot == 0 && let Some(imp) = trait_impl
                    && let crate::TraitSubject::Record(record) = imp.subject {
                    let record = &input.records[record as usize];
                    let (owner, _) = owners[&(0, &record.definition.name)];
                    projection::root_record_type(cx, stable_id, owner, record);
                } else {
                    if let crate::InputType::Function { extern_c, inputs, output } = &param.ty {
                        // TyKind::FnPtr(Binder<FnSigTys>, FnHeader).
                        cx.opaque.emit_raw_bytes(&[14, 0]);
                        cx.opaque.emit_usize(inputs.len() + 1);
                        for input in inputs { cx.opaque.emit_raw_bytes(input.metadata_tags()); }
                        cx.opaque.emit_raw_bytes(output.metadata_tags());
                        cx.opaque.emit_raw_bytes(&[if *extern_c { 64 } else { 66 }, 255]);
                    } else {
                        cx.opaque.emit_raw_bytes(param.ty.scalar().expect("checked scalar input").metadata_tags());
                    }
                }
                if let crate::InputType::Borrow { mutable, .. } = param.ty {
                    cx.opaque.emit_bool(mutable);
                }
            }
            cx.opaque.emit_raw_bytes(function.result.metadata_tags());
            // rustc_abi::ExternAbi::as_packed in the pinned SDK. The low
            // six bits carry C (0) or Rust (2), bit 6 carries safety.
            cx.opaque.emit_u8(if function.extern_c { 64 } else { 66 });
            cx.opaque.emit_u8(u8::MAX); // No splatted argument.
        });
        cx.fact("generics_of", index, |cx| {
            cx.opaque.emit_u8(u8::from(parent.is_some()));
            if let Some(parent) = parent { cx.def(parent); }
            cx.opaque.emit_usize(0); // parent_count
            cx.opaque.emit_usize(0); // own_params
            cx.opaque.emit_usize(0); // param_def_id_to_index
            cx.opaque.emit_bool(false); // has_self
            cx.opaque.emit_bool(false); // has_arg_pos_consts
            cx.opaque.emit_bool(binders != 0);
            if let Some(first) = function.parameters.iter().find(|p| p.ty.borrowed()) {
                cx.span(first.span);
            }
        });
        cx.fact("explicit_clauses_of", index, |cx| {
            cx.opaque.emit_u8(u8::from(parent.is_some()));
            if let Some(parent) = parent { cx.def(parent); }
            cx.opaque.emit_usize(0); // actually no clauses
        });
        cx.fact("type_of", index, |cx| {
            cx.opaque.emit_u8(13); // Original TyKind::FnDef
            cx.def(def_index);
            bound_vars(cx);
            cx.opaque.emit_usize(0); // GenericArgs
        });
        if let Some((program, value, ret)) = &function.const_body {
            // Const { always: false } is the zero/default table entry.
            cx.fact("const_conditions", index, |cx| {
                cx.opaque.emit_u8(0); // no parent
                cx.opaque.emit_usize(0);
            });
            cx.fact("promoted_mir", index, |cx| cx.opaque.emit_usize(0));
            cx.fact("mir_for_ctfe", index, |cx| const_body(cx, def_index, function.span, &function.parameters, function.result, Initializer::Scalar(program), *value, *ret));
        } else {
            cx.table("constness").set(index, &[1]); // NotConst
        }
        cx.array_fact("fn_arg_idents", index, &function.parameters, |cx, param| {
            cx.opaque.emit_u8(1); // Some(Ident)
            cx.symbol(&param.name); cx.span(param.span);
        });
    }

    let tables: Vec<Table> = cx.tables.iter().map(|t| t.encode(&mut cx.opaque)).collect();

    // The pinned Rust export providers stop before querying emission for
    // metadata-only checks. Only a link has mappings from actual instances.
    let mut non_generic: Vec<_> = mappings.iter().filter(|m| m.public).collect();
    non_generic.sort_by_key(|m| m.rust_def_path_hash);
    let exports = cx.array(&non_generic, |cx, mapping| {
        cx.opaque.emit_u8(0); // ExportedSymbol::NonGeneric
        cx.def(mapping.rust_def_index);
        cx.opaque.emit_u8(u8::from(!mapping.no_mangle)); // C = 0, Rust = 1
        cx.opaque.emit_u8(0); // SymbolExportKind::Text
        cx.opaque.emit_bool(false); cx.opaque.emit_bool(false);
    });
    // The original generic-export operation must see the real nonempty graph.
    // Each joined emitted instance is an Item with no generic arguments; none
    // qualifies for its `has_generics` branch. Missing instances were rejected
    // before this operation, rather than replaced by an empty mono graph.
    let completed_by_id: BTreeMap<_, _> = input.functions.iter().map(|f| (f.definition, f)).collect();
    let mut visited_instances = BTreeSet::new();
    for instance in input.emitted {
        let function = completed_by_id.get(&instance.definition).expect("validated instance");
        assert!(visited_instances.insert(function.definition));
        // Closed Function records have ordinary item kind and no generic
        // parameters/arguments, which is precisely this upstream exclusion.
    }
    assert_eq!(visited_instances.len(), mappings.len());

    // Root expansion data is real context, not an omitted hygiene obligation.
    // No expanded identifiers exist in the completed scope. The crate module
    // still records ExpnId::root, so serialize its original root ExpnData/hash.
    let root_expansion = cx.node(|cx| {
        cx.opaque.emit_u8(0); // ExpnKind::Root
        cx.opaque.emit_u32(0); cx.opaque.emit_u32(0); // parent root
        cx.span(Span { file: 0, lo: 0, hi: 0 });
        cx.opaque.emit_u32(0); // disambiguator
        cx.span(Span { file: 0, lo: 0, hi: 0 });
        cx.opaque.emit_u8(0); // allow_internal_unstable
        cx.opaque.emit_u8(3); // Edition2024
        cx.opaque.emit_u8(1); cx.def(0); // macro_def_id = crate root
        cx.opaque.emit_u8(0); // parent_module
        for _ in 0..4 { cx.opaque.emit_bool(false); }
    });
    let root_expansion_hash = cx.node(|cx| cx.opaque.emit_raw_bytes(&[0; 16]));
    let syntax_contexts = TableBuilder::default().encode(&mut cx.opaque);
    let mut expansion_data = TableBuilder::default(); expansion_data.set_position(0, root_expansion);
    let expansion_data = expansion_data.encode(&mut cx.opaque);
    let mut expansion_hashes = TableBuilder::default(); expansion_hashes.set_position(0, root_expansion_hash);
    let expansion_hashes = expansion_hashes.encode(&mut cx.opaque);

    let path_hash_map = cx.node(|cx| {
        let bytes = path_map.raw_bytes();
        cx.opaque.emit_usize(bytes.len()); cx.opaque.emit_raw_bytes(bytes);
        cx.opaque.emit_usize(0); // No nondeterministically allocated definitions.
    });
    let mut source_map = TableBuilder::default();
    for (file, (path, source, normalized)) in files.iter().enumerate() {
        let position = cx.node(|cx| encode_source_file(cx, input, path, source, normalized, file, stable_id));
        source_map.set_position(file, position);
    }
    let source_map = source_map.encode(&mut cx.opaque);
    // Original add_target_modifiers always records TargetFeatures, including
    // an empty value. The admitted x86_64 Linux hard-float context has no CPU
    // or feature override; soft-float is its only modifier feature and is
    // incompatible with this ABI. An absent modifier record is not equivalent
    // to this actual empty modifier value, and breaks original crate checks.
    let target_modifiers = cx.array(&[()], |cx, _| {
        cx.opaque.emit_u8(2); // OptionsTargetModifiers::TargetFeatures
        cx.opaque.emit_str("");
    });
    // Original gather_enabled_denied_partial_mitigations includes disabled
    // mitigations too, sorted by the original kind. In this closed request,
    // StackProtector is None and control-flow guard is not enabled. Omitting
    // StackProtector is different: creader substitutes Enabled(false), whose
    // enum order is lower than StackProtector(None), and warns on a real caller.
    let denied_partial_mitigations = cx.array(&[0u8, 1u8], |cx, &kind| {
        cx.opaque.emit_u8(kind); // StackProtector, then ControlFlowGuard.
        if kind == 0 {
            cx.opaque.emit_u8(1); // DeniedPartialMitigationLevel::StackProtector
            cx.opaque.emit_u8(0); // StackProtector::None
        } else {
            cx.opaque.emit_u8(0); // DeniedPartialMitigationLevel::Enabled
            cx.opaque.emit_bool(false);
        }
    });

    let root = cx.node(|cx| {
        let mut field_index = 0;
        let mut field = |name: &str, f: &mut dyn FnMut(&mut Context)| {
            assert_eq!(ROOT_FIELDS[field_index], name); field_index += 1; f(cx);
        };
        field("header", &mut |cx| cx.crate_header(input.crate_name, false, sdk.target));
        field("stable_crate_id", &mut |cx| cx.opaque.emit_raw_bytes(&stable_id.to_le_bytes()));
        field("required_panic_strategy", &mut |cx| {
            cx.opaque.emit_bool(input.profile.panic_abort);
            if input.profile.panic_abort {
                cx.opaque.emit_u8(1); // Original PanicStrategy::Abort.
            }
        });
        field("panic_in_drop_strategy", &mut |cx| cx.opaque.emit_u8(0));
        field("edition", &mut |cx| cx.opaque.emit_u8(3));
        for name in ["has_global_allocator", "has_alloc_error_handler", "has_panic_handler", "has_default_lib_allocator"] {
            field(name, &mut |cx| cx.opaque.emit_bool(false));
        }
        field("externally_implementable_items", &mut |cx| cx.array_ref(Array::EMPTY));
        field("crate_deps", &mut |cx| cx.array_ref(dependencies));
        for name in ["dylib_dependency_formats", "lib_features", "stability_implications", "lang_items"] {
            field(name, &mut |cx| cx.array_ref(Array::EMPTY));
        }
        field("lang_items_missing", &mut |cx| cx.array_ref(missing_lang_items));
        for name in [
            "stripped_cfg_items", "diagnostic_items", "canonical_symbols", "fake_doc_items", "native_libraries", "foreign_modules",
            ] {
            field(name, &mut |cx| cx.array_ref(Array::EMPTY));
        }
        field("traits", &mut |cx| cx.array_ref(traits));
        field("impls", &mut |cx| cx.array_ref(impls));
        field("incoherent_impls", &mut |cx| cx.array_ref(Array::EMPTY));
        field("interpret_alloc_index", &mut |cx| cx.array_ref(Array::EMPTY));
        field("proc_macro_data", &mut |cx| cx.opaque.emit_u8(0));
        field("tables", &mut |cx| for table in &tables { cx.table_ref(*table); });
        for name in ["debugger_visualizers", "exportable_items", "stable_order_of_exportable_impls"] {
            field(name, &mut |cx| cx.array_ref(Array::EMPTY));
        }
        field("exported_non_generic_symbols", &mut |cx| cx.array_ref(exports));
        field("exported_generic_symbols", &mut |cx| cx.array_ref(Array::EMPTY));
        field("syntax_contexts", &mut |cx| cx.table_ref(syntax_contexts));
        field("expn_data", &mut |cx| cx.table_ref(expansion_data));
        field("expn_hashes", &mut |cx| cx.table_ref(expansion_hashes));
        field("def_path_hash_map", &mut |cx| cx.distance(path_hash_map));
        field("source_map", &mut |cx| cx.table_ref(source_map));
        field("target_modifiers", &mut |cx| cx.array_ref(target_modifiers));
        field("denied_partial_mitigations", &mut |cx| cx.array_ref(denied_partial_mitigations));
        for name in ["compiler_builtins", "needs_allocator", "needs_panic_runtime", "no_builtins", "panic_runtime", "profiler_runtime"] {
            field(name, &mut |cx| cx.opaque.emit_bool(false));
        }
        field("symbol_mangling_version", &mut |cx| cx.opaque.emit_u8(1));
        field("specialization_enabled_in", &mut |cx| cx.opaque.emit_bool(false));
        assert_eq!(field_index, ROOT_FIELDS.len());
    });

    // Original metadata hashing uses XXH3-128 over a supplemental semantic
    // fingerprint followed by the bytes through CrateRoot, with header slots
    // zero during hashing. Native checked source/request/object identities take
    // the place of the Rust HIR/query-state supplement. This is a conservative
    // native change detector, not a claim of byte-identical Rust HIR hashing.
    let supplement = semantic_fingerprint(input, sdk, link);
    let mut hasher = XxHash3_128::new();
    hasher.write(&supplement[..16]); hasher.write(&cx.opaque.data);
    let crate_hash = hasher.finish_128().to_le_bytes();
    let unhashed = cx.node(|cx| {
        cx.opaque.emit_str(input.extra_filename); // Actual original request, outside the semantic hash.
        cx.opaque.emit_usize(sdk.dependencies.len() + 1);
        cx.opaque.emit_str(""); // LOCAL_CRATE filler.
        for dep in &sdk.dependencies { cx.opaque.emit_str(&dep.extra_filename); }
    });
    cx.opaque.emit_raw_bytes(b"rust-end-file");
    let mut metadata = cx.opaque.finish();
    metadata[8..16].copy_from_slice(&(root as u64).to_le_bytes());
    metadata[16..24].copy_from_slice(&(unhashed as u64).to_le_bytes());
    metadata[24..40].copy_from_slice(&crate_hash);
    let metadata_stub = (input.embed_metadata == Some(false)).then(|| {
        // Original encode_metadata stub: only CrateHeader, unhashed position 0,
        // and the already computed full metadata SVH. No second analysis/hash.
        let mut stub = Context::empty();
        stub.metadata_header(sdk);
        let root = stub.node(|cx| cx.crate_header(input.crate_name, true, sdk.target));
        stub.opaque.emit_raw_bytes(b"rust-end-file");
        let mut bytes = stub.opaque.finish();
        bytes[8..16].copy_from_slice(&(root as u64).to_le_bytes());
        bytes[24..40].copy_from_slice(&crate_hash);
        bytes
    });
    Ok(Encoded { metadata, metadata_stub, stable_crate_id: stable_id, crate_hash, symbols: mappings })
}

fn codegen_attrs(cx: &mut Context, inline_never: bool, symbol_name: Option<&str>) {
    // Original CodegenFnAttrs::new for the admitted ordinary function/profile:
    // every field follows the original struct's derived serialization order.
    cx.opaque.emit_u32(0); // flags
    cx.opaque.emit_u8(if inline_never { 3 } else { 0 }); // InlineAttr::Never or None.
    cx.opaque.emit_u8(0); // optimize Default
    cx.opaque.emit_bool(symbol_name.is_some());
    if let Some(name) = symbol_name { cx.symbol(name); }
    cx.opaque.emit_usize(0); // foreign_item_symbol_aliases
    cx.opaque.emit_u8(0); // link_ordinal
    cx.opaque.emit_usize(0); // target_features
    cx.opaque.emit_bool(false); // safe_target_features
    cx.opaque.emit_u8(0); // linkage
    cx.opaque.emit_u8(0); // import_linkage
    cx.opaque.emit_u8(0); // link_section
    cx.opaque.emit_u16(0); // Original SanitizerSet empty (fixed-width u16).
    cx.opaque.emit_u8(2); // RtsanSetting::Caller
    for _ in 0..6 { cx.opaque.emit_u8(0); } // Remaining six Option fields.
}

/// rustc_span records the removed BOM at position zero and the running
/// difference after each retained LF. Borrow when no newline is changed.
fn normalize_source(source: &str) -> (Cow<'_, str>, Vec<(u32, u32)>) {
    let mut positions = Vec::new();
    let mut bom = 0;
    let source = if let Some(text) = source.strip_prefix('\u{feff}') {
        bom = 3;
        positions.push((0, bom));
        text
    } else {
        source
    };
    let mut lines = source.match_indices("\r\n").peekable();
    if lines.peek().is_none() {
        return (Cow::Borrowed(source), positions);
    }
    let mut normalized = String::with_capacity(source.len());
    let mut previous = 0;
    for (start, _) in lines {
        normalized.push_str(&source[previous..start]);
        normalized.push('\n');
        previous = start + 2;
        positions.push((normalized.len() as u32, bom + (previous - normalized.len()) as u32));
    }
    normalized.push_str(&source[previous..]);
    (Cow::Owned(normalized), positions)
}

fn encode_source_file(cx: &mut Context, input: &Input<'_>, source_path: &str, source: &str,
    normalized_source: &str, file: usize, stable_id: u64) {
    let working_directory = input.working_directory;
    cx.opaque.emit_u8(0); // FileName::Real
    cx.opaque.emit_u8(0); // RealFileName.local removed by update_for_crate_metadata
    cx.opaque.emit_str(source_path);
    cx.opaque.emit_str(working_directory);
    cx.opaque.emit_str(source_path); // Already absolute embeddable_name.
    cx.opaque.emit_u8(0); // No remap scopes in this original request.
    cx.opaque.emit_u8(0); // SourceFileHashAlgorithm::Md5
    cx.opaque.emit_usize(32);
    cx.opaque.emit_raw_bytes(&Md5::digest(source.as_bytes()));
    cx.opaque.emit_raw_bytes(&[0; 16]);
    cx.opaque.emit_u8(0); // checksum_hash None
    cx.opaque.emit_u32(normalized_source.len() as u32);
    cx.opaque.emit_u32(source.len() as u32); // Original unnormalized_source_len.

    // Original SourceFile difference-list encoding and normalized UTF-8 positions.
    let mut lines = vec![0u32];
    let mut multibyte = Vec::new();
    for (index, ch) in normalized_source.char_indices() {
        if ch == '\n' && index + 1 < normalized_source.len() {
            lines.push((index + 1) as u32);
        } else if !ch.is_ascii() {
            multibyte.push((index as u32, ch.len_utf8() as u8));
        }
    }
    cx.opaque.emit_u32(lines.len() as u32);
    let max_line_length = lines.windows(2).map(|pair| pair[1] - pair[0]).max().unwrap_or(0);
    let bytes_per_diff = match max_line_length { 0..=0xff => 1, 0x100..=0xffff => 2, _ => 4 };
    cx.opaque.emit_u8(bytes_per_diff);
    for pair in lines.windows(2) {
        cx.opaque.emit_raw_bytes(&(pair[1] - pair[0]).to_le_bytes()[..bytes_per_diff as usize]);
    }
    cx.opaque.emit_usize(multibyte.len());
    for (position, bytes) in multibyte {
        cx.opaque.emit_u32(position);
        cx.opaque.emit_u8(bytes);
    }
    cx.opaque.emit_raw_bytes(&source_file_id(input, source_path, stable_id));
    cx.opaque.emit_usize(cx.normalized_positions[file].len());
    for &(position, difference) in &cx.normalized_positions[file] {
        cx.opaque.emit_u32(position);
        cx.opaque.emit_u32(difference);
    }
    cx.opaque.emit_u32(0); // local crate
}

fn source_file_id(input: &Input<'_>, source_path: &str, stable_id: u64) -> [u8; 16] {
    use crate::upstream::stable_hash::{FromStableHash, SipHasher128Hash, StableSipHasher128};
    struct Hash128([u64; 2]);
    impl FromStableHash for Hash128 {
        type Hash = SipHasher128Hash;
        fn from(SipHasher128Hash(parts): Self::Hash) -> Self { Self(parts) }
    }
    // StableSourceFileId::from_filename_for_export over the exact exported
    // RealFileName. The trivial enum variants use upstream StableHash's u8
    // discriminants; path components use its original explicit boundary tags.
    let mut hash = StableSipHasher128::new();
    hash.write_u8(0); // FileName::Real
    hash.write_u8(0); // local None
    stable_path(source_path, &mut hash);
    stable_path(input.working_directory, &mut hash);
    stable_path(source_path, &mut hash);
    hash.write_u8(0); // scopes
    hash.write_u8(1); hash.write_u64(stable_id); // Some(StableCrateId)
    let Hash128([a, b]) = hash.finish::<Hash128>();
    let mut bytes = [0; 16]; bytes[..8].copy_from_slice(&a.to_le_bytes()); bytes[8..].copy_from_slice(&b.to_le_bytes()); bytes
}

fn stable_path(path: &str, hash: &mut crate::upstream::stable_hash::StableSipHasher128) {
    // This source context is explicitly POSIX absolute Unicode. The original
    // Path::components removes repeated separators and inner CurDir entries,
    // keeps ParentDir, and emits one RootDir. Hash original encoded component
    // bytes, exactly as Unix OsStr::hash, with original stable-path tags.
    hash.write_u8(0); // StartOfPath
    hash.write_usize(0); hash.write_u8(7); // RootDir
    let components = path.split('/').filter(|part| !part.is_empty() && *part != ".");
    for (index, component) in components.enumerate() {
        hash.write_usize(index + 1);
        if component == ".." { hash.write_u8(9); }
        else { hash.write_u8(10); component.as_bytes().hash(hash); }
    }
    hash.write_u8(11); // EndOfPath
}

fn semantic_fingerprint(input: &Input<'_>, sdk: &Sdk, link: bool) -> [u8; 16] {
    use crate::upstream::stable_hash::{FromStableHash, SipHasher128Hash, StableSipHasher128};
    struct Fingerprint([u64; 2]);
    impl FromStableHash for Fingerprint {
        type Hash = SipHasher128Hash;
        fn from(SipHasher128Hash(parts): Self::Hash) -> Self { Self(parts) }
    }
    let mut digest = StableSipHasher128::new();
    for part in [b"lustr-completed-scalar-metadata-v2".as_slice(), input.source.as_bytes(),
        input.crate_name.as_bytes(), input.metadata.as_bytes(), sdk.target.triple().as_bytes(),
        sdk.receipt_hash.as_slice()] {
        digest.write_u64(part.len() as u64); digest.write(part);
    }
    for module in input.modules {
        digest.write(b"lustr-module-source-v1");
        for part in [module.definition.name.as_bytes(), module.source.as_bytes()] {
            digest.write_u64(part.len() as u64);
            digest.write(part);
        }
    }
    for dependency in &sdk.direct_dependency {
        digest.write(b"lustr-direct-dependency");
        digest.write(dependency);
    }
    digest.write_u64(input.objects.len() as u64);
    for object in input.objects {
        digest.write_u64(object.member.len() as u64); digest.write(object.member.as_bytes());
        digest.write(&object.producer_object_sha256); digest.write_u64(object.definitions.len() as u64);
        for definition in &object.definitions { digest.write_u64(definition.krate); digest.write_u64(definition.path); }
    }
    digest.write(&[input.profile.overflow_checks as u8, input.profile.debug_assertions as u8]);
    if !link {
        digest.write(b"lustr-metadata-only-check");
    }
    // Upstream tracks the unstable Option<bool> itself, not just its effective
    // default. Keep the qualified absent-option encoding unchanged; explicit
    // true/false are distinct native supplemental facts. Forced lint/JSON are
    // excluded from the upstream crate hash and do not enter this supplement.
    if let Some(embed) = input.embed_metadata {
        digest.write(b"lustr-tracked-unstable-embed-metadata");
        digest.write_u8(embed as u8);
    }
    let Fingerprint([a, b]) = digest.finish::<Fingerprint>();
    let mut bytes = [0; 16]; bytes[..8].copy_from_slice(&a.to_le_bytes()); bytes[8..].copy_from_slice(&b.to_le_bytes()); bytes
}

#[cfg(test)]
mod path_tests {
    use super::*;
    use crate::upstream::stable_hash::{FromStableHash, SipHasher128Hash, StableSipHasher128};
    struct Words([u64; 2]);
    impl FromStableHash for Words {
        type Hash = SipHasher128Hash;
        fn from(SipHasher128Hash(words): Self::Hash) -> Self { Self(words) }
    }
    #[test]
    fn posix_adapter_preserves_original_path_and_os_string_hashes() {
        for path in ["/", "//", "/a/b", "/a//./b/../c/", "/./a/../../x", "/α/字.rs", "/a/b\\c"] {
            let mut original = StableSipHasher128::new();
            original.write_u8(0);
            for (index, component) in std::path::Path::new(path).components().enumerate() {
                original.write_usize(index);
                match component {
                    std::path::Component::RootDir => original.write_u8(7),
                    std::path::Component::CurDir => original.write_u8(8),
                    std::path::Component::ParentDir => original.write_u8(9),
                    std::path::Component::Normal(name) => { original.write_u8(10); name.hash(&mut original); }
                    std::path::Component::Prefix(_) => unreachable!(),
                }
            }
            original.write_u8(11);
            let mut adapted = StableSipHasher128::new();
            stable_path(path, &mut adapted);
            assert_eq!(original.finish::<Words>().0, adapted.finish::<Words>().0, "{path}");
        }
    }
}

enum Initializer<'a> {
    Scalar(&'a crate::ScalarBody),
    Array(&'a [u64]),
}

fn constant_type(cx: &mut Context, ty: crate::ScalarType, length: Option<usize>) {
    if length.is_some() { cx.opaque.emit_u8(8); }
    cx.opaque.emit_raw_bytes(ty.metadata_tags());
    if let Some(n) = length { projection::array_length(cx, n as u64); }
}

/// Encode a completed expression as one typed basic block.
/// Pinned rustc_middle::mir::Body, Runtime(PostCleanup). Every temporary
/// has one write before its first use. The last write targets RETURN_PLACE.
fn const_body(cx: &mut Context, def: u32, item: Span, params: &[crate::Parameter], result: crate::ScalarType, program: Initializer<'_>, value: Span, ret: Span) {
    let location = |cx: &mut Context, span| {
        cx.span(span);
        cx.opaque.emit_u32(0); // outermost SourceScope
    };
    let place = |cx: &mut Context, local: usize| {
        cx.opaque.emit_usize(local);
        cx.opaque.emit_usize(0); // no projections
    };
    let copy = |cx: &mut Context, slot: usize| {
        cx.opaque.emit_u8(0); // Operand::Copy
        place(cx, slot + 1);
    };
    let literal = |cx: &mut Context, ty: crate::ScalarType, bits: u64| {
        cx.opaque.emit_u8(2); // Operand::Constant
        cx.span(value);
        cx.opaque.emit_raw_bytes(&[0, 2, 0, 0]); // no user type, Val(Scalar(Int))
        let size = ty.literal_bytes();
        cx.opaque.emit_u8(size as u8);
        cx.opaque.emit_raw_bytes(&bits.to_le_bytes()[..size]);
        cx.opaque.emit_raw_bytes(ty.metadata_tags());
    };
    let ops = match program {
        Initializer::Scalar(crate::ScalarBody::Expression(ops)) => ops.as_slice(),
        _ => &[][..],
    };
    // Split only at a checked debit. The condition and operands are
    // already evaluated, and a successful edge resumes at the Sub.
    let checked = |op: &&crate::ScalarStep| matches!(op, crate::ScalarStep::CheckedSubU64(..));
    let blocks = 1 + ops.iter().filter(checked).count();
    cx.opaque.emit_usize(blocks);
    let mut block = 0;
    let statements = |start: usize| 1 + ops[start + 1..].iter().take_while(|s| !checked(s)).count();
    cx.opaque.emit_usize(if blocks == 1 { ops.len().max(1) } else { statements(0) });
    let mut array_length = None;
    if let Initializer::Array(xs) = program {
        location(cx, value);
        cx.opaque.emit_u8(0);
        place(cx, 0);
        cx.opaque.emit_raw_bytes(&[9, 0]); // Aggregate(Array(element), operands)
        cx.opaque.emit_raw_bytes(result.metadata_tags());
        cx.opaque.emit_usize(xs.len());
        for &bits in xs { literal(cx, result, bits); }
        cx.opaque.emit_u8(0);
        array_length = Some(xs.len());
    } else if let Initializer::Scalar(crate::ScalarBody::Argument(slot)) = program {
        location(cx, value);
        cx.opaque.emit_u8(0); // StatementKind::Assign
        place(cx, 0);
        cx.opaque.emit_u8(0); // Rvalue::Use
        copy(cx, *slot);
        cx.opaque.emit_u8(0); // no retag
        cx.opaque.emit_u8(0); // no statement debug records
    }
    for (i, &step) in ops.iter().enumerate() {
        let step = if let crate::ScalarStep::CheckedSubU64(a, b, flag) = step {
            cx.opaque.emit_raw_bytes(&[0, 1]); // end of statements, Some(terminator)
            location(cx, value);
            cx.opaque.emit_u8(9); // TerminatorKind::Assert
            copy(cx, flag);
            cx.opaque.emit_raw_bytes(&[0, 1, 3]); // false, AssertKind::Overflow, BinOp::Sub
            copy(cx, a);
            copy(cx, b);
            block += 1;
            cx.opaque.emit_usize(block);
            cx.opaque.emit_raw_bytes(&[0, 0]); // unwind Continue, not a cleanup
            cx.opaque.emit_usize(statements(i));
            crate::ScalarStep::Binary(crate::ScalarOp::Sub, a, b)
        } else { step };
        location(cx, value);
        cx.opaque.emit_u8(0);
        place(cx, if i + 1 == ops.len() { 0 } else { params.len() + 1 + i });
        match step {
            crate::ScalarStep::Literal(ty, bits) => {
                cx.opaque.emit_u8(0); // Rvalue::Use
                literal(cx, ty, bits);
                cx.opaque.emit_u8(0); // no retag
            }
            crate::ScalarStep::CheckedSubU64(..) => unreachable!(),
            crate::ScalarStep::Binary(op, a, b) => {
                cx.opaque.emit_u8(6); // Rvalue::BinaryOp
                cx.opaque.emit_u8(op as u8);
                copy(cx, a);
                copy(cx, b);
            }
            crate::ScalarStep::HalfU64(a) => {
                cx.opaque.emit_u8(6);
                cx.opaque.emit_u8(16); // BinOp::Shr
                copy(cx, a);
                literal(cx, crate::ScalarType::Integer(crate::IntegerType::U64), 1);
            }
        }
        cx.opaque.emit_u8(0);
    }
    cx.opaque.emit_u8(0); // no trailing records
    cx.opaque.emit_u8(1); // Some(terminator)
    location(cx, Span { lo: item.hi, ..item });
    cx.opaque.emit_u8(4); // TerminatorKind::Return
    cx.opaque.emit_u8(0); // not a cleanup
    cx.opaque.emit_u8(2); // MirPhase::Runtime
    cx.opaque.emit_u8(1); // RuntimePhase::PostCleanup
    cx.opaque.emit_usize(2); // phase pass count
    cx.opaque.emit_u8(0); // InstanceKind::Item
    cx.def(def);
    cx.opaque.emit_u8(0); // not a promoted body
    cx.opaque.emit_usize(1); // scopes
    cx.span(item);
    cx.opaque.emit_raw_bytes(&[0, 0, 0]); // no parent or inlining
    cx.opaque.emit_u8(0); // no coroutine
    cx.opaque.emit_usize(1 + params.len() + ops.len().saturating_sub(1));
    let local = |cx: &mut Context, mutable, ty: crate::ScalarType, span| {
        cx.opaque.emit_u8(u8::from(mutable));
        constant_type(cx, ty, array_length);
        cx.opaque.emit_u8(0); // no user type projection
        location(cx, span);
    };
    local(cx, true, result, ret);
    for p in params { local(cx, false, p.ty.scalar().expect("validated scalar CTFE input"), p.span); }
    for op in ops.iter().take(ops.len().saturating_sub(1)) { local(cx, true, op.result(), value); }
    cx.opaque.emit_usize(0); // canonical user annotations
    cx.opaque.emit_usize(params.len());
    cx.opaque.emit_u8(0); // no spread argument
    cx.opaque.emit_usize(params.len());
    for (i, p) in params.iter().enumerate() {
        cx.symbol(&p.name);
        location(cx, p.span);
        cx.opaque.emit_u8(0); // no composite fragment
        cx.opaque.emit_u8(0); // VarDebugInfoContents::Place
        place(cx, i + 1);
        cx.opaque.emit_u8(1);
        cx.opaque.emit_u16((i + 1) as u16);
    }
    cx.span(item);
    cx.opaque.emit_u8(1); // required constants known
    cx.opaque.emit_usize(0);
    cx.opaque.emit_u8(0); // no mentioned items
    cx.opaque.emit_u8(0); // monomorphic
    cx.opaque.emit_raw_bytes(&[0, 0, 0, 0]); // no injection, error or coverage
}
