//! Transport-independent artifact work after one native completion/emission.
//! Shared by the public retained owner and the bounded research caller. Source
//! is consumed only as the already checked snapshot; no frontend enters here.
use crate::{def,diag};
use crate::driver::library::{Object as NativeObject,Snapshot,history};
use crate::driver::library::completion::{Family, Function, NamedDefinition, Types};
use lustr_metadata_encoder as metadata;
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::{collections::{BTreeMap,BTreeSet},io::Write,path::{Path,PathBuf},sync::Arc};
#[path="unit_object.rs"]
pub(crate) mod unit_object;
#[path="metadata_archive.rs"]
mod archive;

pub(crate) struct Context {
    pub crate_name:String, pub metadata:String, pub extra_filename:String,
    pub source:PathBuf, pub cwd:String, pub profile:metadata::Profile,
}
impl Context {
    pub fn archive_name(&self)->String {format!("lib{}{}.rlib",self.crate_name,self.extra_filename)}
}
pub(crate) struct Service {
    sdk:Arc<metadata::Sdk>, context:Context,
    originals:BTreeMap<u64,Original>, renamed:BTreeMap<(u64,String),Renamed>,
    pub artifact:Option<Arc<Artifact>>,
    check_metadata: Option<(u64, Arc<Vec<u8>>)>,
    artifact_context: Option<metadata::Sdk>,
    // At most three embedding choices for the current native snapshot.
    variants:BTreeMap<Option<bool>,Arc<Artifact>>,
    published:Option<Arc<Artifact>>, policy:history::Policy,
    original_used:BTreeMap<u64,u64>, renamed_used:BTreeMap<(u64,String),u64>,
    evicted_originals:Vec<u64>, evicted_renamed:Vec<(u64,String)>,
    active_entries:usize, inactive_entries:usize, inactive_bytes:usize,

}
impl Service {
    pub fn new(sdk:Arc<metadata::Sdk>,context:Context)->Result<Self,String> {
        Ok(Self{sdk,context,originals:BTreeMap::new(),renamed:BTreeMap::new(),artifact:None,check_metadata:None,artifact_context:None,variants:BTreeMap::new(),published:None,
            policy:history::policy()?,original_used:BTreeMap::new(),renamed_used:BTreeMap::new(),
            evicted_originals:Vec::new(),evicted_renamed:Vec::new(),active_entries:0,inactive_entries:0,inactive_bytes:0})
    }
    pub fn policy(&self)->history::Policy{self.policy}
    pub fn begin_request(&mut self){self.evicted_originals.clear();self.evicted_renamed.clear();}
    pub fn published(&mut self,artifact:Arc<Artifact>){
        if self.published.as_ref().is_none_or(|old|!Arc::ptr_eq(old,&artifact)) {
            self.published=Some(artifact);self.prune();
        }
    }
    pub fn history(&self)->Value {
        json!({"active_entries":self.active_entries,"inactive_entries":self.inactive_entries,"inactive_bytes":self.inactive_bytes,
            "metadata_variants":self.variants.len(),"metadata_variant_limit":3,
            "evicted_original_serials":self.evicted_originals,"evicted_renamed":self.evicted_renamed.iter().map(|(serial,mapping)|
                json!({"serial":serial,"mapping_sha256":hash(mapping.as_bytes())})).collect::<Vec<_>>()})
    }
    fn prune(&mut self){
        #[derive(Clone,PartialEq,Eq,PartialOrd,Ord)]
        enum Key{Original(u64),Renamed((u64,String))}
        let mut protected=BTreeSet::new();
        let generation=self.artifact.as_ref().map_or(0,|a|a.generation);
        for artifact in self.variants.values().chain(self.published.iter()) {
            protected.extend(artifact.native_serials.iter().copied().map(Key::Original));
            protected.extend(artifact.rename_keys.iter().cloned().map(Key::Renamed));
        }
        for key in &protected {match key {
            Key::Original(serial)=>{self.original_used.insert(*serial,generation);},
            Key::Renamed(key)=>{self.renamed_used.insert(key.clone(),generation);},
        }}
        let entries=|this:&Self| {
            this.originals.iter().map(|(serial,original)|(Key::Original(*serial),*this.original_used.get(serial).unwrap_or(&0),original.bytes()))
                .chain(this.renamed.iter().map(|(key,renamed)|(Key::Renamed(key.clone()),*this.renamed_used.get(key).unwrap_or(&0),
                    key.1.capacity()+renamed.bytes.capacity()+renamed.hash.capacity()+std::mem::size_of::<Renamed>()))).collect::<Vec<_>>()
        };
        let inactive=entries(self).into_iter().filter(|(key,_,_)|!protected.contains(key)).collect();
        for key in history::victims(inactive,self.policy){match key {
            Key::Original(serial)=>{self.originals.remove(&serial);self.original_used.remove(&serial);self.evicted_originals.push(serial);},
            Key::Renamed(key)=>{self.renamed.remove(&key);self.renamed_used.remove(&key);self.evicted_renamed.push(key);},
        }}
        self.active_entries=0;self.inactive_entries=0;self.inactive_bytes=0;
        for (key,_,bytes) in entries(self){
            if protected.contains(&key){self.active_entries+=1;}
            else{self.inactive_entries+=1;self.inactive_bytes+=bytes;}
        }
    }
}
struct Original {
    hash: String,
    digest: [u8;32],
    helpers: Vec<String>,
    symbols: BTreeSet<String>,
}
impl Original {
    fn bytes(&self)->usize {std::mem::size_of::<Self>()+self.hash.capacity()+self.helpers.capacity()*std::mem::size_of::<String>()+self.helpers.iter().map(String::capacity).sum::<usize>()+self.symbols.iter().map(String::capacity).sum::<usize>()}
}
#[derive(Clone)]
struct Renamed { bytes: Arc<Vec<u8>>, hash: String }
pub(crate) struct Artifact {
    pub generation: u64,
    rust_debug: bool,
    pub files: BTreeMap<String,Arc<Vec<u8>>>,
    pub fields: Value,
    pub archive: Arc<Vec<u8>>,
    native_serials:BTreeSet<u64>, rename_keys:BTreeSet<(u64,String)>,
}
fn digest_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 15) as usize] as char);
    }
    out
}
fn hash(bytes: &[u8]) -> String {
    digest_hex(&Sha256::digest(bytes).into())
}
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("create {}: {error}", path.display()))?;
    file.write_all(bytes).map_err(|error| format!("write {}: {error}", path.display()))
}
fn native_id(id: def::DiskDefId) -> metadata::NativeId {
    metadata::NativeId { krate: id.krate.0, path: id.hash.0 }
}
fn span(value: diag::Span) -> metadata::Span {
    metadata::Span { file: value.file.0, lo: value.lo, hi: value.hi }
}
/// Localize only after the relocatable link has resolved cross-unit calls.
/// The wrapper generator supplies the ABI names. Never infer them from
/// spelling conventions or publish helper symbols alongside a C API.
pub(crate) fn isolate_static_exports(bytes: &mut [u8], exports: &[String], unwind: bool) -> Result<(), String> {
    unit_object::localize_archive(bytes, exports)?;
    let file = object::File::parse(&*bytes).map_err(|e| e.to_string())?;
    if file.section_by_name(".init_array").is_none() {
        return Err("static archive lost runtime initialization".into());
    }
    if unwind && file.section_by_name(".eh_frame").is_none_or(|section| section.size() == 0) {
        return Err("static archive lost unwind frames".into());
    }
    for sym in file.symbols().filter(|s| s.is_global()) {
        let name = sym.name().map_err(|e| e.to_string())?;
        if sym.is_undefined() {
            if ["f_", "fl_", "tramp_"].iter().any(|prefix| name.strip_prefix(prefix)
                .is_some_and(|tag| tag.len() == 16 && tag.bytes().all(|b| b.is_ascii_hexdigit()))) {
                return Err(format!("unresolved native function in static archive: {name}"));
            }
            continue;
        }
        if sym.kind() != object::SymbolKind::Text || sym.is_weak() {
            return Err(format!("unexpected static archive definition {name}"));
        }
    }
    Ok(())
}

/// The same GNU archive writer as the paired Rust source. Member data is
/// borrowed from the completed generation. The default object reader emits
/// the ELF symbol index in member order. No external tools or temporary
/// member files participate in production assembly.
pub(crate) fn assemble_archive(files: &BTreeMap<String, Arc<Vec<u8>>>, members: &[String]) -> Result<Vec<u8>, String> {
    use ar_archive_writer::{ArchiveKind, DEFAULT_OBJECT_READER, NewArchiveMember, write_archive_to_stream};
    let mut inputs = Vec::with_capacity(members.len());
    let mut bytes = 0usize;
    for name in members {
        let data = files.get(name).ok_or("missing checked archive member")?;
        bytes = bytes.checked_add(data.len()).ok_or("archive size overflow")?;
        inputs.push(NewArchiveMember::new(data.as_slice(), &DEFAULT_OBJECT_READER, name.clone()));
    }
    let mut out = std::io::Cursor::new(Vec::with_capacity(bytes.saturating_add(4096)));
    write_archive_to_stream(&mut out, &inputs, ArchiveKind::Gnu, false, None)
        .map_err(|error| format!("build GNU archive: {error}"))?;
    let bytes = out.into_inner();
    verify_members(&bytes, files, members)?;
    Ok(bytes)
}

/// Compare allocated bytes and actual relocation targets across symbol
/// renaming. Numeric symbol indexes may change; their semantic targets may not.
pub(crate) fn object_contents(bytes: &[u8], mapping: &BTreeMap<String, String>) -> Result<Value, String> {
    let file = object::File::parse(bytes).map_err(|error| error.to_string())?;
    let mut sections = Vec::new();
    for section in file.sections() {
        let object::SectionFlags::Elf { sh_flags, .. } = section.flags() else {
            return Err("non-ELF emitted section".into());
        };
        if sh_flags & u64::from(object::elf::SHF_ALLOC) == 0 {
            continue;
        }
        let mut relocations = Vec::new();
        for (offset, relocation) in section.relocations() {
            let target = match relocation.target() {
                object::RelocationTarget::Symbol(index) => {
                    let symbol = file.symbol_by_index(index).map_err(|error| error.to_string())?;
                    if symbol.kind() == object::SymbolKind::Section {
                        let index = symbol.section_index().ok_or("section symbol has no section")?;
                        format!(
                            "section:{}",
                            file.section_by_index(index).map_err(|error| error.to_string())?.name().map_err(|error| error.to_string())?
                        )
                    } else {
                        let name = symbol.name().map_err(|error| error.to_string())?;
                        format!("symbol:{}", mapping.get(name).map_or(name, String::as_str))
                    }
                }
                object::RelocationTarget::Section(index) => format!(
                    "section:{}",
                    file.section_by_index(index).map_err(|error| error.to_string())?.name().map_err(|error| error.to_string())?
                ),
                object::RelocationTarget::Absolute => "absolute".into(),
                _ => return Err("unrepresented emitted relocation target".into()),
            };
            relocations.push(json!([
                offset,
                format!("{:?}", relocation.kind()),
                format!("{:?}", relocation.encoding()),
                relocation.size(),
                relocation.addend(),
                target
            ]));
        }
        sections.push(
            json!({"name":section.name().map_err(|error| error.to_string())?,"size":section.size(),"align":section.align(),"flags":sh_flags,
            "data_sha256":hash(section.data().map_err(|error| error.to_string())?),"relocations":relocations}),
        );
    }
    let mut symbols = Vec::new();
    for symbol in file.symbols() {
        let name = symbol.name().map_err(|error| error.to_string())?;
        let section = match symbol.section() {
            object::SymbolSection::Section(index) => format!(
                "section:{}",
                file.section_by_index(index).map_err(|error| error.to_string())?.name().map_err(|error| error.to_string())?
            ),
            other => format!("{other:?}"),
        };
        symbols.push(json!([mapping.get(name).map_or(name, String::as_str), section,
            symbol.address(), symbol.size(), format!("{:?}", symbol.kind()),
            format!("{:?}", symbol.scope()), symbol.is_weak(), format!("{:?}", symbol.flags())]));
    }
    symbols.sort_by_cached_key(Value::to_string);
    Ok(json!({"sections": sections, "symbols": symbols}))
}

fn id_value(id:def::DiskDefId)->Value { json!([id.krate.0,id.hash.0]) }
fn definition_name(snapshot:&Snapshot,id:def::DiskDefId)->Value {
    let name=snapshot.functions.iter().find(|f|f.definition()==id).map(|f|f.name()).unwrap_or("<absent>");
    json!({"name":name,"native_id":id_value(id)})
}
pub(crate) fn mapped_functions(functions: &[Function]) -> Vec<metadata::Function> {
    functions.iter().map(|f|metadata::Function {extern_c:f.extern_c,no_mangle:f.no_mangle,module:f.module,definition:native_id(f.definition()),name:f.name().into(),
        receiver:f.receiver.as_ref().map(|(owner, item)| (owner.clone(), span(*item))),
        name_span:span(f.name_span()),span:span(f.span()),public:f.visibility()==crate::driver::library::completion::Visibility::Public,
        docs:mapped_docs(f.docs()),
        inline_never:f.inline_never(),
        const_body:f.const_body.as_ref().map(|(program, value, ret)| {
            use crate::{ast::BinOp as B, ty::defs::ScalarBody};
            use metadata::ScalarOp as P;
            let checked = match program {
                ScalarBody::Argument(slot) => metadata::ScalarBody::Argument(*slot),
                ScalarBody::Expression(ops) => metadata::ScalarBody::Expression(ops.iter().map(|&step| {
                    let (op, a, b) = match step {
                        crate::ty::defs::ScalarStep::Literal(ty, bits) => {
                            let ty = metadata::ScalarType::from_rust_name(ty.name()).expect("completed literal type");
                            return metadata::ScalarStep::Literal(ty, bits);
                        }
                        crate::ty::defs::ScalarStep::HalfU64(a) => return metadata::ScalarStep::HalfU64(a),
                        crate::ty::defs::ScalarStep::CheckedSubU64(a, b, flag) => return metadata::ScalarStep::CheckedSubU64(a, b, flag),
                        crate::ty::defs::ScalarStep::Binary(op, a, b) => (op, a, b),
                    };
                    let op = match op {
                        B::Sub => P::Sub, B::Eq => P::Eq, B::Ne => P::Ne, B::Le => P::Le, B::Lt => P::Lt,
                        B::Ge => P::Ge, B::Gt => P::Gt, B::BitAnd => P::BitAnd, B::BitOr => P::BitOr,
                        _ => unreachable!("only completed predicates reach scalar metadata"),
                    };
                    metadata::ScalarStep::Binary(op, a, b)
                }).collect()),
            };
            (checked, span(*value), span(*ret))
        }),
        parameters:f.parameters().iter().map(|p|metadata::Parameter{name:p.name().into(),span:span(p.span()),
            ty:match p.ty() {
                crate::driver::imports::InputType::Value(t) => metadata::InputType::Value(
                    metadata::ScalarType::from_rust_name(t.name()).expect("completed parameter type")),
                crate::driver::imports::InputType::Borrow { referent, mutable } => metadata::InputType::Borrow {
                    referent: metadata::ScalarType::from_rust_name(referent.name()).expect("completed referent"), mutable: *mutable,
                },
                crate::driver::imports::InputType::Function { extern_c, inputs, output } => metadata::InputType::Function {
                    extern_c: *extern_c,
                    inputs: inputs.iter().map(|s| metadata::ScalarType::from_rust_name(s.name()).expect("checked callback input")).collect(),
                    output: metadata::ScalarType::from_rust_name(output.name()).expect("checked callback result"),
                },
            }}).collect(),
        result:metadata::ScalarType::from_rust_name(f.result().name()).expect("completed result type"),
        calls:f.calls().iter().copied().map(native_id).collect() }).collect()
}

fn definition(item: &NamedDefinition) -> metadata::NamedDefinition {
    metadata::NamedDefinition { name: item.name.clone(), name_span: span(item.name_span), span: span(item.span) }
}

fn mapped_field(ty: &crate::driver::imports::FieldType) -> metadata::FieldType {
    use crate::driver::imports::FieldType;
    match ty {
        FieldType::Scalar(kind) => metadata::FieldType::Scalar(
            metadata::ScalarType::from_rust_name(kind.name()).expect("completed field type")),
        FieldType::Parameter(slot) => metadata::FieldType::Parameter(*slot),
        FieldType::Array(element, len) => metadata::FieldType::Array(Box::new(mapped_field(element)), *len),
        FieldType::Tuple(items) => metadata::FieldType::Tuple(items.iter().map(mapped_field).collect()),
        FieldType::Record(owner, args) => metadata::FieldType::Record(*owner, args.iter().map(mapped_field).collect()),
    }
}

fn mapped_modules(types: Option<&Types>) -> Vec<metadata::Module<'_>> {
    let Some(modules) = types.and_then(Types::modules) else { return Vec::new(); };
    modules.declarations.iter().map(|&(file, ref item, public)| {
        let file = diag::FileId(file);
        metadata::Module { public, definition: definition(item), path: modules.sources.path(file),
            source: modules.sources.text(file).expect("matched file module") }
    }).collect()
}

fn mapped_reexports(types: Option<&Types>) -> Vec<metadata::Reexport> {
    use crate::driver::library::completion::ExportTarget;
    let Some(Types::Items { reexports, .. }) = types else { return Vec::new(); };
    reexports.iter().map(|item| metadata::Reexport {
        definition: definition(&item.definition),
        target: match item.target {
            ExportTarget::Function(id) => metadata::ExportTarget::Function(native_id(id)),
            ExportTarget::Constant(index) => metadata::ExportTarget::Constant(index),
            ExportTarget::Alias(index) => metadata::ExportTarget::Alias(index),
            ExportTarget::Record(index) => metadata::ExportTarget::Record(index),
            ExportTarget::ImportedItem(id) => metadata::ExportTarget::ImportedItem(native_id(id)),
        },
    }).collect()
}

fn mapped_constants(types: Option<&Types>) -> Vec<metadata::Constant> {
    let Some(Types::Items { constants, .. }) = types else { return Vec::new(); };
    constants.iter().map(|c| metadata::Constant {
        public: c.public,
        definition: definition(&c.definition),
        docs: mapped_docs(&c.docs),
        ty: metadata::ScalarType::from_rust_name(c.ty.name()).expect("checked constant type"),
        bits: match &c.bits {
            crate::driver::imports::ConstantBits::Scalar(x) => metadata::ConstantBits::Scalar(*x),
            crate::driver::imports::ConstantBits::Array(xs) => metadata::ConstantBits::Array(xs.clone()),
        },
        type_span: span(c.type_span), value_span: span(c.value_span),
    }).collect()
}

fn mapped_docs(docs: &[crate::driver::library::completion::DocComment]) -> Vec<metadata::DocComment> {
    docs.iter().map(|doc| metadata::DocComment {
        span: span(doc.span), text: doc.text.clone(), block: doc.block,
    }).collect()
}

fn mapped_aliases(types: Option<&Types>) -> Vec<metadata::Alias> {
    let Some(Types::Items { aliases, .. }) = types else { return Vec::new(); };
    aliases.iter().map(|alias| metadata::Alias {
        public: alias.public, definition: definition(&alias.definition),
        docs: mapped_docs(&alias.docs), ty: metadata::ScalarType::from_rust_name(alias.ty.name()).expect("checked alias type"),
    }).collect()
}

fn mapped_templates(types: Option<&Types>) -> Vec<metadata::Template> {
    let Some(Types::Items { templates, .. }) = types else { return Vec::new(); };
    templates.iter().map(|t| metadata::Template {
        inherited: t.inherited,
        implementation: t.implementation.as_ref().map(|(owner, item)| (owner.clone(), span(*item))),
        id: native_id(t.id), definition: definition(&t.definition), docs: mapped_docs(&t.docs),
        parameters: t.parameters.iter().map(definition).collect(),
        inputs: t.inputs.iter().map(|(name, token, ty)| (name.clone(), span(*token), mapped_field(ty))).collect(),
        output: mapped_field(&t.output), result_span: span(t.result_span), projected: t.projected, moves: t.moves.clone(),
    }).collect()
}

fn mapped_traits(types: Option<&Types>) -> Vec<metadata::Trait> {
    let Some(Types::Items { traits, .. }) = types else { return Vec::new(); };
    traits.iter().map(|t| metadata::Trait {
        definition: definition(&t.definition),
        methods: t.methods.iter().map(|method| metadata::TraitMethod {
            definition: definition(&method.definition), receiver: span(method.receiver),
            input: match method.input {
                crate::driver::imports::InputType::Function { .. } => unreachable!("checked receiver"),
                crate::driver::imports::InputType::Value(()) => metadata::InputType::Value(()),
                crate::driver::imports::InputType::Borrow { mutable, .. } =>
                    metadata::InputType::Borrow { referent: (), mutable },
            },
            result: metadata::ScalarType::from_rust_name(method.result.name()).expect("checked trait result"),
        }).collect(),
        implementations: t.implementations.iter().map(|&(owner, at)| {
            use crate::driver::imports::TraitSubject;
            let subject = match owner {
                TraitSubject::Record(slot) => metadata::TraitSubject::Record(slot),
                TraitSubject::Scalar(kind) => metadata::TraitSubject::Scalar(
                    metadata::ScalarType::from_rust_name(kind.name()).expect("checked implementation type")),
            };
            (subject, span(at))
        }).collect(),
    }).collect()
}

fn mapped_records(types: Option<&Types>) -> Vec<metadata::Record> {
    let Some(Types::Items { records, .. }) = types else { return Vec::new(); };
    let constructor = |c| match c {
        crate::driver::imports::StructCtor::Tuple => metadata::StructCtor::Tuple,
        crate::driver::imports::StructCtor::Unit => metadata::StructCtor::Unit,
    };
    let field = |f: &crate::driver::library::completion::RecordField| metadata::RecordField {
        definition: definition(&f.definition), docs: mapped_docs(&f.docs), public: f.public, ty: mapped_field(&f.ty),
    };
    records.iter().map(|record| metadata::Record {
        layout: match record.layout {
            crate::driver::imports::RecordLayout::Rust => metadata::RecordLayout::Rust,
            crate::driver::imports::RecordLayout::C => metadata::RecordLayout::C,
            crate::driver::imports::RecordLayout::CUnion => metadata::RecordLayout::CUnion,
        },
        constructor: record.constructor.map(constructor),
        definition: definition(&record.definition),
        parameters: record.parameters.iter().map(definition).collect(),
        docs: mapped_docs(&record.docs), must_use: record.must_use.map(span),
        variants: record.variants.as_ref().map(|vs| vs.iter().map(|v| metadata::EnumVariant {
            constructor: v.constructor.map(constructor), fields: v.fields.iter().map(field).collect(),
            definition: definition(&v.definition), docs: mapped_docs(&v.docs),
        }).collect()),
        fields: record.fields.iter().map(field).collect(),
    }).collect()
}

fn mapped_family(family: &Family) -> metadata::ProjectionFamily {
    use crate::check::generics::ProjectionReferent;
    let integer = |kind: crate::ty::IntTy| metadata::IntegerType::from_rust_name(kind.name())
        .expect("completed associated integer type");
    metadata::ProjectionFamily {
        receiver: definition(&family.receiver), family: definition(&family.family), item: definition(&family.item),
        lifetime: family.lifetime.name.clone(), lifetime_span: span(family.lifetime.span),
        implementation: family.implementation.as_ref().map(|implementation| metadata::ProjectionImplementation {
            span: span(implementation.span), item: definition(&implementation.item),
            lifetime: implementation.lifetime.name.clone(), lifetime_span: span(implementation.lifetime.span),
            receiver_outlives: implementation.receiver_outlives.map(span),
            referent: match implementation.referent {
                ProjectionReferent::Bool => metadata::ProjectionReferent::Bool,
                ProjectionReferent::Char => metadata::ProjectionReferent::Char,
                ProjectionReferent::Integer(kind) => metadata::ProjectionReferent::Integer(integer(kind)),
                ProjectionReferent::IntegerSlice(kind) => metadata::ProjectionReferent::IntegerSlice(integer(kind)),
                ProjectionReferent::Str => metadata::ProjectionReferent::Str,
            },
        }),
    }
}
/// Check the x86-64 FDE for the one body in this unwind unit.
fn check_unwind_frame(file: &object::File<'_>, body_name: &str, compiled_with_clang: bool) -> Result<(), String> {
    let error = "native scalar object lacks a valid unwind range";
    let body = file.symbols().find(|symbol| symbol.name().is_ok_and(|name| name == body_name)).ok_or(error)?;
    let frames = file.section_by_name(".eh_frame").ok_or(error)?;
    let bytes = frames.data().map_err(|_| error)?;
    let mut relocations = frames.relocations();
    let (position, relocation) = relocations.next().ok_or(error)?;
    let object::RelocationTarget::Symbol(target) = relocation.target() else { return Err(error.into()); };
    let target = file.symbol_by_index(target).map_err(|_| error)?;
    let expected = object::RelocationFlags::Elf { r_type: object::elf::R_X86_64_PC32 };
    if relocations.next().is_some() || target.kind() != object::SymbolKind::Section
        || target.section_index() != body.section_index()
        || relocation.flags() != expected || relocation.addend() != 0 || body.address() != 0 {
        return Err(error.into());
    }

    // A DWARF32 FDE starts with its length and backwards CIE offset,
    // followed by the pcrel/sdata4 start and range.
    let position = usize::try_from(position).map_err(|_| error)?;
    let start = position.checked_sub(8).ok_or(error)?;
    let end = position.checked_add(8).ok_or(error)?;
    let mut fields = bytes.get(start..end).ok_or(error)?.chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().unwrap()));
    let [length, cie, pc, range] = std::array::from_fn(|_| fields.next().unwrap());
    let fde_end = start.checked_add(4).and_then(|start| start.checked_add(length as usize)).ok_or(error)?;
    // TinyCC ends the section with a terminator; LLVM ends at the FDE.
    let end_marker: &[u8] = if compiled_with_clang { &[] } else { &[0; 4] };
    if start == 0 || cie as usize != start + 4 || pc != 0 || range == 0 || u64::from(range) != body.size()
        || fde_end < end || bytes.get(fde_end..) != Some(end_marker) {
        return Err(error.into());
    }
    Ok(())
}

fn check_object(
    object: &NativeObject, function: &Function, linkage: &BTreeMap<def::DiskDefId, &str>,
    panic_abort: bool,
) -> Result<Original, String> {
    let symbols=unit_object::symbols(&object.bytes)?;
    let helpers: Vec<_> = (panic_abort && !object.uses_llvm).then(|| object.symbol.replacen("f_","tramp_",1)).into_iter().collect();
    let definitions = std::iter::once(&object.symbol).chain(&helpers)
        .map(|name| name.as_bytes().to_vec()).collect::<BTreeSet<_>>();
    let mut expected_calls:BTreeSet<Vec<u8>>=function.calls().iter().map(|id| {
        linkage.get(id)
            .map(|symbol| symbol.as_bytes().to_vec()).ok_or("completed call has no actual object or imported linkage")
    }).collect::<Result<_,_>>()?;
    // An optimizer can remove an overflow branch it proves unreachable.
    // Any remaining runtime call must match a checked primitive operation
    // in this exact body and pass the same relocation checks as a callee.
    for op in &function.overflow {
        let name = format!("lust_panic_{op}_overflow").into_bytes();
        if symbols.undefined.contains(&name) { expected_calls.insert(name); }
    }
    if symbols.defined!=definitions || symbols.functions!=definitions || symbols.undefined!=expected_calls {
        return Err("per-function native ELF definition/call ownership differs from the completed graph".into());
    }
    // Actual x64 call relocations must name exactly the completed
    // source callees. Section/local relocations are not external dependencies.
    let file=object::File::parse(object.bytes.as_slice()).map_err(|e|e.to_string())?;
    if !panic_abort {
        check_unwind_frame(&file, &object.symbol, object.compiled_with_clang)?;
    }
    let mut used=BTreeSet::new();
    for section in file.sections() {
        for (offset,relocation) in section.relocations() {
            let object::RelocationTarget::Symbol(index)=relocation.target() else {continue};
            let symbol=file.symbol_by_index(index).map_err(|e|e.to_string())?;
            if !symbol.is_undefined() {continue;}
            let name=symbol.name_bytes().map_err(|e|e.to_string())?;
            if name.is_empty() {return Err("unnamed undefined relocation".into());}
            let flags=relocation.flags();
            let object::RelocationFlags::Elf{r_type}=flags else {return Err("non-ELF call relocation".into())};
            let data=section.data().map_err(|e|e.to_string())?;
            let offset:usize=offset.try_into().map_err(|_|"relocation offset overflow")?;
            if !matches!(r_type,object::elf::R_X86_64_PC32|object::elf::R_X86_64_PLT32)
                || relocation.addend()!=-4 || offset==0 || !matches!(data.get(offset-1),Some(0xe8|0xe9))
                || offset.checked_add(4).is_none_or(|end|end>data.len()) {
                return Err("native undefined reference is not a represented direct scalar call".into());
            }
            used.insert(name.to_vec());
        }
    }
    if used!=expected_calls {return Err("completed native call lacks actual relocation evidence".into());}
    let digest: [u8; 32] = Sha256::digest(object.bytes.as_slice()).into();
    Ok(Original {
        hash: digest_hex(&digest), digest, helpers,
        symbols: symbols.defined.into_iter().chain(symbols.undefined)
            .map(|s| String::from_utf8(s).map_err(|e| e.to_string())).collect::<Result<_, _>>()?,
    })
}
fn verify_members(bytes:&[u8],files:&BTreeMap<String,Arc<Vec<u8>>>,members:&[String])->Result<(),String> {
    let archive=object::read::archive::ArchiveFile::parse(bytes).map_err(|e|e.to_string())?;
    let mut actual=Vec::new();
    for member in archive.members() {
        let member=member.map_err(|e|e.to_string())?;
        let name=std::str::from_utf8(member.name()).map_err(|e|e.to_string())?;
        let expected=files.get(name).ok_or("archive contains an unowned member")?;
        if member.data(bytes).map_err(|e|e.to_string())?!=expected.as_slice() {return Err("archive member changed actual bytes".into());}
        actual.push(name.to_owned());
    }
    if actual!=members {return Err("archive inventory is missing, duplicated or reordered".into());}
    Ok(())
}
impl Service {
    // A provider body edit can leave every checked consumer body intact
    // while changing the SVH that Rust reads from rmeta and rlib. Keep the
    // native object history and last durable publication across that edit.
    fn select_artifact_context(&mut self, context: Option<&metadata::Sdk>) {
        if self.artifact_context.as_ref() != context {
            self.variants.clear();
            self.check_metadata = None;
            self.artifact_context = context.cloned();
        }
    }

    pub(crate) fn check_metadata(
        &mut self, generation: u64, source: &str, functions: &[Function], types: Option<&Types>,
        dependency_context: Option<&metadata::Sdk>, report: &mut Value,
    ) -> Result<Arc<Vec<u8>>, String> {
        self.select_artifact_context(dependency_context);
        if let Some((cached, bytes)) = &self.check_metadata
            && *cached == generation
        {
            report["artifact_reused"] = json!(true);
            return Ok(bytes.clone());
        }
        report["phase"] = json!("source-owned-encode");
        report["counts"]["metadata_encodes"] = json!(1);
        let input = metadata::Input {
            crate_name: &self.context.crate_name,
            metadata: &self.context.metadata,
            extra_filename: &self.context.extra_filename,
            embed_metadata: None,
            source_path: self.context.source.to_str().ok_or("source path is not Unicode")?,
            working_directory: &self.context.cwd,
            source,
            modules: &mapped_modules(types),
            root_span: metadata::Span { file: 0, lo: 0, hi: source.len() as u32 },
            profile: self.context.profile,
            functions: &mapped_functions(functions),
            aliases: &mapped_aliases(types),
            templates: &mapped_templates(types),
            traits: &mapped_traits(types),
            records: &mapped_records(types),
            constants: &mapped_constants(types),
            reexports: &mapped_reexports(types),
            emitted: &[],
            backend_helpers: &[],
            objects: &[],
        };
        let sdk = dependency_context.unwrap_or(&self.sdk);
        let bytes = Arc::new(if let Some(Types::Family(family)) = types {
            metadata::encode_projection_check(&input, sdk, &mapped_family(family))?
        } else {
            metadata::encode_check(&input, sdk)?
        });
        self.check_metadata = Some((generation, bytes.clone()));
        Ok(bytes)
    }

    pub(crate) fn artifact(&mut self,snapshot:&Snapshot,step:&Path,report:&mut Value,materialize:bool)->Result<Arc<Artifact>,String> {
        self.artifact_with_options(snapshot,materialize.then_some(step),report,None,None)
    }
    pub(crate) fn artifact_with_options(&mut self,snapshot:&Snapshot,step:Option<&Path>,report:&mut Value,
        embed_metadata:Option<bool>, dependency_context:Option<&metadata::Sdk>)->Result<Arc<Artifact>,String> {
        self.select_artifact_context(dependency_context);
        let stage=step.map(|step| step.join("staging"));
        report["phase"]=json!("staging");
        let same_emission = |artifact: &Artifact| artifact.generation == snapshot.generation && artifact.rust_debug == snapshot.rust_debug;
        let cached=self.variants.get(&embed_metadata).filter(|a|same_emission(a)).cloned();
        let reused=cached.is_some();
        if let Some(stage) = &stage { std::fs::create_dir(stage).map_err(|e|format!("create owned staging: {e}"))?; }
        if !reused {
            let functions=mapped_functions(&snapshot.functions);
            let instances:Vec<_>=snapshot.objects.iter().map(|(o,_)|metadata::EmittedFunction{definition:native_id(o.definition),symbol:o.symbol.clone()}).collect();
            // The native emitter produces one object in declaration order.
            // Check that correspondence once and resolve every relocation
            // through the same local and imported definition index.
            if snapshot.objects.len() != snapshot.functions.len() {
                return Err("native object inventory differs from completed declarations".into());
            }
            let mut linkage: BTreeMap<_, _> = snapshot.extern_symbols.iter()
                .map(|(id, name)| (*id, name.as_str())).collect();
            for ((object, _), function) in snapshot.objects.iter().zip(snapshot.functions.iter()) {
                if function.definition() != object.definition
                    || linkage.insert(object.definition, object.symbol.as_str()).is_some() {
                    return Err("native object identity differs from completed declaration".into());
                }
            }
            for ((object, _), function) in snapshot.objects.iter().zip(snapshot.functions.iter()) {
                if let std::collections::btree_map::Entry::Vacant(entry) = self.originals.entry(object.serial) {
                    entry.insert(check_object(object, function, &linkage, self.context.profile.panic_abort)?);
                }
            }
            let mut objects:Vec<_>=snapshot.objects.iter().map(|(o,_)|metadata::ObjectMember{
                member:format!("{}_{:016x}.o",self.context.crate_name,o.definition.hash.0),producer_object_sha256:self.originals[&o.serial].digest,
                definitions:vec![native_id(o.definition)]}).collect();
            objects.sort_by(|a,b|a.member.cmp(&b.member));
            let helpers:Vec<_>=snapshot.objects.iter().flat_map(|(o,_)|self.originals[&o.serial].helpers.clone()).collect();
            report["phase"]=json!("source-owned-encode");report["counts"]["metadata_encodes"]=json!(1);
            let input = metadata::Input {crate_name:&self.context.crate_name,metadata:&self.context.metadata,extra_filename:&self.context.extra_filename,embed_metadata,
                source_path:self.context.source.to_str().ok_or("source path is not Unicode")?,working_directory:&self.context.cwd,
                modules:&mapped_modules(snapshot.types.as_deref()),
                source:&snapshot.source,root_span:metadata::Span{file:0,lo:0,hi:snapshot.source.len() as u32},
                aliases:&mapped_aliases(snapshot.types.as_deref()),
                templates:&mapped_templates(snapshot.types.as_deref()),
                traits:&mapped_traits(snapshot.types.as_deref()),
                records:&mapped_records(snapshot.types.as_deref()),
                constants:&mapped_constants(snapshot.types.as_deref()),
                reexports:&mapped_reexports(snapshot.types.as_deref()),
                profile:self.context.profile,functions:&functions,emitted:&instances,backend_helpers:&helpers,objects:&objects};
            let sdk = dependency_context.unwrap_or(&self.sdk);
            let encoded = if let Some(Types::Family(family)) = snapshot.types.as_deref() {
                metadata::encode_projection_archive(&input, sdk, &mapped_family(family))?
            } else {
                metadata::encode(&input, sdk)?
            };
            let mut mapping:BTreeMap<_,_>=encoded.symbols.iter().map(|s|(s.native_symbol.clone(),s.rust_symbol.clone())).collect();
            for op in snapshot.functions.iter().flat_map(|f| f.overflow.iter()).collect::<BTreeSet<_>>() {
                let rust = sdk.overflow_symbol(op).ok_or("checked arithmetic requires the authenticated core identity")?;
                mapping.insert(format!("lust_panic_{op}_overflow"), rust);
            }
            let rename_text:String=mapping.iter().map(|(native,rust)|format!("{native} {rust}\n")).collect();
            let mut files:BTreeMap<String,Arc<Vec<u8>>>=BTreeMap::new();
            files.insert("symbols.map".into(),Arc::new(rename_text.into_bytes()));
            files.insert("lib.rmeta".into(),Arc::new(archive::wrapper_for_target(self.sdk.target(),None,b".rmeta",encoded.metadata_stub.as_deref().unwrap_or(&encoded.metadata))?));
            let metadata_hash = hash(&encoded.metadata);
            files.insert(format!("{}.rmeta",self.context.crate_name),Arc::new(encoded.metadata));
            let member_names:Vec<_>=objects.iter().map(|o|o.member.as_str()).collect();
            let link = if snapshot.functions.is_empty() && snapshot.types.is_some() {
                metadata::encode_projection_link()
            } else {
                metadata::encode_rlib_link(&member_names)?
            };
            files.insert("lib.rmeta-link".into(),Arc::new(archive::wrapper_for_target(self.sdk.target(),None,b".rmeta-link",&link)?));
            let mut object_records=Vec::new();
            let mut rename_keys=BTreeSet::new();
            for ((object, object_reused), function) in snapshot.objects.iter().zip(snapshot.functions.iter()) {
                let member=format!("{}_{:016x}.o",self.context.crate_name,object.definition.hash.0);
                let original_name=format!("native_{:016x}.o",object.definition.hash.0);
                let extension = if object.uses_llvm { "ll" } else { "c" };
                let source_name=format!("native_{:016x}.{extension}",object.definition.hash.0);
                // Both collections are ordered. Visiting only the object's
                // symbols preserves the exact key without scanning the crate.
                let relevant_mapping: String = self.originals[&object.serial].symbols.iter()
                    .filter_map(|native| mapping.get(native).map(|rust| format!("{native} {rust}\n"))).collect();
                let key=(object.serial,relevant_mapping);
                rename_keys.insert(key.clone());
                report["phase"]=json!("native-symbol-map");
                let renamed=if let Some(renamed)=self.renamed.get(&key) {
                    renamed.clone()
                } else {
                    let (old,bytes)=unit_object::rebind(&object.bytes,&mapping)?;
                    let new=unit_object::symbols(&bytes)?;
                    let expected=|names:&BTreeSet<Vec<u8>>|names.iter().map(|name|mapping.get(String::from_utf8_lossy(name).as_ref())
                        .map_or_else(||name.clone(),|name|name.as_bytes().to_vec())).collect::<BTreeSet<_>>();
                    if new.defined!=expected(&old.defined) || new.functions!=expected(&old.functions) || new.undefined!=expected(&old.undefined)
                        || object_contents(&object.bytes,&mapping)?!=object_contents(&bytes,&BTreeMap::new())? {
                        return Err("renamed per-function object changed native bytes, relocations or ownership".into());
                    }
                    let renamed=Renamed{hash:hash(&bytes),bytes:Arc::new(bytes)};
                    self.renamed.insert(key,renamed.clone());renamed
                };
                files.insert(member.clone(),renamed.bytes.clone());
                let mut record = json!({"name":function.name(),
                    "native_id":id_value(object.definition),"native_symbol":object.symbol,"rust_symbol":mapping[&object.symbol],"member":member,
                    "original_sha256":self.originals[&object.serial].hash,"renamed_sha256":renamed.hash,"reused":object_reused,
                    "native_object_serial":object.serial,"original_path":format!("staging/{original_name}"),"renamed_path":format!("staging/{member}")});
                record[if object.uses_llvm { "llvm_ir_path" } else { "c_path" }] = json!(format!("staging/{source_name}"));
                object_records.push(record);
            }
            let mut members=vec!["lib.rmeta".to_owned(),"lib.rmeta-link".to_owned()];
            members.extend(objects.iter().map(|o|o.member.clone()));
            report["phase"]=json!("native-archive");
            report["counts"]["archive_builds"]=json!(1);
            let bytes=assemble_archive(&files, &members)?;
            let fields=json!({"objects":object_records,"archive_members":members,"rlib_sha256":hash(&bytes),
                "source_sha256":hash(snapshot.source.as_bytes()),"metadata_sha256":metadata_hash,"backend_helpers":helpers,
                "embed_metadata":embed_metadata,"metadata_is_stub":encoded.metadata_stub.is_some(),
                "stable_crate_id":format!("{:016x}",encoded.stable_crate_id),
                "crate_hash_le_hex":encoded.crate_hash.iter().map(|b|format!("{b:02x}")).collect::<String>(),
                "symbol_mapping":encoded.symbols.iter().map(|s|json!({"native_id":[s.definition.krate,s.definition.path],"rust_def_index":s.rust_def_index,
                    "rust_def_path_hash":format!("{:016x}",s.rust_def_path_hash),"native":s.native_symbol,"rust":s.rust_symbol,"public":s.public})).collect::<Vec<_>>(),
                "functions":functions.iter().map(|f|json!({"name":f.name,"native_id":[f.definition.krate,f.definition.path],"public":f.public,
                    "name_span":[f.name_span.lo,f.name_span.hi],"span":[f.span.lo,f.span.hi],"parameters":f.parameters.iter().map(|p|json!({"name":p.name,"span":[p.span.lo,p.span.hi]})).collect::<Vec<_>>(),
                    "calls":f.calls.iter().map(|id|json!([id.krate,id.path])).collect::<Vec<_>>()})).collect::<Vec<_>>()});
            let artifact=Arc::new(Artifact{generation:snapshot.generation,rust_debug:snapshot.rust_debug,files,fields,archive:Arc::new(bytes),
                native_serials:snapshot.objects.iter().map(|(object,_)|object.serial).collect(),rename_keys});
            // Replace variant history only after construction succeeds. The last
            // durable publication remains protected even across generations.
            self.variants.retain(|_,a|same_emission(a));
            self.variants.insert(embed_metadata,artifact.clone());
            self.artifact=Some(artifact);
            self.prune();
        } else {
            self.artifact=cached;
        }
        let artifact=self.artifact.as_ref().unwrap();
        if let Some(stage) = stage {
            for (name,bytes) in &artifact.files {put(&stage.join(name),bytes)?;}
            put(&stage.join(self.context.archive_name()),&artifact.archive)?;
            for (key,value) in artifact.fields.as_object().unwrap(){report[key]=value.clone();}
            // Observation follows actual per-request native object reuse.
            let records = report["objects"].as_array_mut().unwrap();
            if records.len() != snapshot.objects.len() { return Err("artifact object inventory changed".into()); }
            for (record, (object, reused)) in records.iter_mut().zip(&snapshot.objects) {
                if record["native_object_serial"].as_u64() != Some(object.serial) {
                    return Err("artifact/native object generations differ".into());
                }
                // The current snapshot already owns the original bytes.
                // Even a later observation of a cached generation can use
                // them directly after matching the native serial above.
                let stem = format!("native_{:016x}", object.definition.hash.0);
                let extension = if object.uses_llvm { "ll" } else { "c" };
                put(&stage.join(format!("{stem}.o")), &object.bytes)?;
                put(&stage.join(format!("{stem}.{extension}")), object.source_text.as_bytes())?;
                record["reused"] = json!(reused);
            }
        }
        report["artifact_reused"]=json!(reused);
        Ok(artifact.clone())
    }
}
