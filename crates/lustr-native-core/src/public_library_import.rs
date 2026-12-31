//! Join the real Cargo metadata artifact to the original native resolver.

use std::{path::{Path, PathBuf}, sync::Arc};

use crate::{
    borrowck::RegionSig,
    check::{collect::{self, Program}, generics::{ImportedProjection, ProjectionReferent}},
    def,
    diag::{Diag, Span},
    driver,
    driver::graph::Namespace,
    driver::imports::{CargoDefinitions, FieldType, InputType, ProjectionDefinition, RecordDefinition, RecordLayout, ScalarFunction, ScalarType, StructCtor, TraitSubject, VariantDefinition},
    intern::{Interner, Sym},
    protocol::ExternMetadata,
    resolve::imports::{Bind, DefInfo, ExternInfo, InsertOut, ResKind, ResolvedTables, Target, VisKind},
    ty::{self, TyIntern},
};
use lustr_metadata_encoder::{IntegerType, Sdk, PublicKind, read_cargo_crate};

use super::{Installed, Stamp, metadata_query::MetadataReader, stamp};

fn shape(constructor: Option<StructCtor>) -> collect::VariantShape {
    match constructor {
        Some(StructCtor::Unit) => collect::VariantShape::Unit,
        Some(StructCtor::Tuple) => collect::VariantShape::Tuple,
        None => collect::VariantShape::Named,
    }
}

fn native_field(ty: &lustr_metadata_encoder::FieldType) -> FieldType {
    use lustr_metadata_encoder::FieldType as Imported;
    match ty {
        Imported::Scalar(kind) => FieldType::Scalar(native_scalar_type(*kind)),
        Imported::Parameter(slot) => FieldType::Parameter(*slot),
        Imported::Array(element, len) => FieldType::Array(Box::new(native_field(element)), *len),
        Imported::Tuple(items) => FieldType::Tuple(items.iter().map(native_field).collect()),
        Imported::Record(owner, args) => FieldType::Record(*owner, args.iter().map(native_field).collect()),
    }
}

fn native_input(t: &lustr_metadata_encoder::InputType<lustr_metadata_encoder::ScalarType>) -> InputType<ScalarType> {
    match t {
        lustr_metadata_encoder::InputType::Function { extern_c, inputs, output } => InputType::Function {
            extern_c: *extern_c, inputs: inputs.iter().copied().map(native_scalar_type).collect(), output: native_scalar_type(*output),
        },
        lustr_metadata_encoder::InputType::Value(t) => InputType::Value(native_scalar_type(*t)),
        lustr_metadata_encoder::InputType::Borrow { referent, mutable } =>
            InputType::Borrow { referent: native_scalar_type(*referent), mutable: *mutable },
    }
}

fn native_scalar_type(kind: lustr_metadata_encoder::ScalarType) -> ScalarType {
    match kind {
        lustr_metadata_encoder::ScalarType::Integer(int) => ScalarType::Integer(native_integer_type(int)),
        lustr_metadata_encoder::ScalarType::Bool => ScalarType::Bool,
        lustr_metadata_encoder::ScalarType::Char => ScalarType::Char,
    }
}

fn native_integer_type(ty: IntegerType) -> ty::IntTy {
    match ty {
        IntegerType::Isize => ty::IntTy::Isize,
        IntegerType::I8 => ty::IntTy::I8,
        IntegerType::I16 => ty::IntTy::I16,
        IntegerType::I32 => ty::IntTy::I32,
        IntegerType::I64 => ty::IntTy::I64,
        IntegerType::I128 => ty::IntTy::I128,
        IntegerType::Usize => ty::IntTy::Usize,
        IntegerType::U8 => ty::IntTy::U8,
        IntegerType::U16 => ty::IntTy::U16,
        IntegerType::U32 => ty::IntTy::U32,
        IntegerType::U64 => ty::IntTy::U64,
        IntegerType::U128 => ty::IntTy::U128,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Identity {
    pub name: String,
    pub svh: [u8; 16],
    pub suffix: String,
}

#[derive(Clone)]
pub(super) struct Import {
    pub(super) facts: Arc<CargoDefinitions>,
    pub(super) stamp: Stamp,
    pub(super) identity: Identity,
    pub(super) requires_abort: bool,
    pub(super) code_free: bool,
    pub(super) dependencies: Vec<Identity>,
    pub(super) pending_exports: Vec<(String, usize, usize, PublicKind)>,
    pub(super) public_items: Arc<std::collections::BTreeMap<usize, (PublicKind, u64)>>,
    pub(super) artifact_identity: String,
    pub(super) metadata: Arc<[u8]>,
    pub(super) embedded_archive: Option<Arc<[u8]>>,
    pub(super) scalar: Option<Arc<lustr_metadata_encoder::ScalarImport>>,
    // Some(empty) is still a driver-supplied interface. Provenance must
    // survive a cache hit even when no extra SDK files were opened.
    interface_inputs: Option<Vec<(PathBuf, Stamp)>>,
}

impl Import {
    pub(super) fn read_for_library_at(
        request: &ExternMetadata, installed: &Installed, search_paths: &[PathBuf], index: def::CrateId,
        sdk: &Sdk, standard: Option<&Sdk>, previous: Option<&Self>,
    ) -> Result<Self, super::ImportFailure> {
        Self::read_with_interface(request, sdk, standard, index,
            false, Some((&installed.metadata_reader, search_paths, false)), previous)
    }

    pub(super) fn read(
        request: &ExternMetadata, sdk: &Sdk, standard: Option<&Sdk>, index: def::CrateId,
        executable: bool,
    ) -> Result<Self, String> {
        Self::read_with_interface(request, sdk, standard, index, executable, None, None)
            .map_err(|error| error.message().to_owned())
    }

    pub(super) fn read_for_cargo(
        request: &ExternMetadata, sdk: &Sdk, standard: Option<&Sdk>, index: def::CrateId, reader: &MetadataReader,
        search_paths: &[PathBuf], linking: bool, previous: Option<&Self>,
    ) -> Result<Self, super::ImportFailure> {
        Self::read_with_interface(request, sdk, standard, index, true, Some((reader, search_paths, linking)), previous)
    }

    fn read_with_interface(
        request: &ExternMetadata, sdk: &Sdk, standard: Option<&Sdk>, index: def::CrateId,
        executable: bool, reader: Option<(&MetadataReader, &[PathBuf], bool)>, previous: Option<&Self>,
    ) -> Result<Self, super::ImportFailure> {
        let path = &request.artifact;
        let before = stamp(path)?;
        // Retain only direct native facts from this owner's SDK and mode.
        // Resolved reexports carry graph-local DefIds and must be joined anew.
        // A driver query, even an empty one, never supplies a native cache hit.
        let previous = previous.filter(|old| {
            old.interface_inputs.is_none() && !old.facts.transitive
                && old.facts.imported_exports.is_empty() && old.pending_exports.is_empty()
                && old.facts.index == index && old.facts.alias == request.alias
                && path.as_os_str() == std::ffi::OsStr::new(&old.artifact_identity)
                && old.scalar.is_none() == executable
        });
        if let Some(old) = previous && old.stamp == before {
            return Ok(old.clone());
        }
        let bytes: Arc<[u8]> = std::fs::read(path).map_err(|e| format!("read extern input {}: {e}", path.display()))?.into();
        // Cargo can replace a file with identical bytes. For --extern=.rlib
        // compare the entire archive, including code outside the metadata.
        if let Some(old) = previous
            && old.embedded_archive.as_ref().unwrap_or(&old.metadata).as_ref() == bytes.as_ref()
        {
            if stamp(path)? != before { return Err("extern changed during revalidation".into()); }
            return Ok(Self { stamp: before, ..old.clone() });
        }
        // A library can also receive an explicit archive through --extern.
        // Use the supplied bytes, never a neighboring metadata sidecar.
        let from_archive = path.extension().is_some_and(|ext| ext == "rlib");
        let data: &[u8] = if from_archive { super::executable::embedded_metadata(&bytes)? } else { &bytes };
        let local = read_cargo_crate(data, sdk, standard, executable);
        let Some((leaf, projection)) = local else {
            if from_archive && !executable {
                return Err("library --extern archive lacks a supported full embedded interface".into());
            }
            let Some((reader, search_paths, linking)) = reader else {
                return Err("extern artifact has no represented interface in the pinned SDK".into());
            };
            let interface = reader.read(&request.alias, path, &bytes, search_paths);
            let observed = stamp(path)?;
            if observed != before {
                // Cargo may hard-link published metadata while it is being
                // read. Check the bytes before adopting the new file stamp.
                let current = std::fs::read(path).map_err(|error| format!("revalidate extern metadata: {error}"))?;
                if current.as_slice() != bytes.as_ref() || stamp(path)? != observed {
                    return Err("extern metadata generation changed during the Rust query".into());
                }
            }
            let interface = interface?;
            let extension = if from_archive { "rlib" } else { "rmeta" };
            let filename = format!("lib{}{}.{extension}", interface.name, interface.suffix);
            if path.file_name().is_none_or(|name| name != filename.as_str()) {
                return Err("extern metadata filename or generation changed".into());
            }
            if !executable || linking {
                return Err(super::ImportFailure::RequiresRust("the original Rust crate requires its artifact context"));
            }
            let facts = Arc::new(CargoDefinitions {
                alias: request.alias.clone(), crate_name: interface.name.clone(), stable: interface.stable,
                index, functions: interface.functions, constants: Vec::new(), reexports: Vec::new(), imported_exports: Vec::new(), transitive: false, aliases: Vec::new(), templates: Vec::new(), records: Vec::new(), traits: Vec::new(), projection: None,
            });
            return Ok(Self {
                facts, stamp: observed,
                identity: Identity { name: interface.name, svh: interface.svh, suffix: interface.suffix },
                requires_abort: interface.requires_abort,
                code_free: false,
                // Original Rust loaded these standard dependencies from the SDK.
                // They remain bound as inputs and introduce no native user modules.
                dependencies: Vec::new(), pending_exports: Vec::new(), public_items: Default::default(),
                artifact_identity: path.to_str().ok_or("extern metadata path is not Unicode")?.into(),
                metadata: bytes,
                embedded_archive: None,
                scalar: None,
                interface_inputs: Some(interface.inputs),
            });
        };
        let extension = if from_archive { "rlib" } else { "rmeta" };
        let expected = format!("lib{}{}.{extension}", leaf.name, leaf.filename_suffix);
        if path.file_name().is_none_or(|name| name != expected.as_str()) || stamp(path)? != before {
            return Err("extern metadata filename or generation changed".into());
        }
        let scalar = if executable { None } else {
            Some(Arc::new(lustr_metadata_encoder::ScalarImport::from_graph_node(&leaf)))
        };
        let functions = leaf
            .functions
            .iter()
            .map(|function| ScalarFunction {
                extern_c: function.extern_c,
                module: function.module.map(|(name, hash, public)| (name.to_owned(), def::DefPathHash(hash), public)),
                const_body: function.const_body.as_ref().map(|body| {
                    use crate::{ast::BinOp as B, ty::defs::ScalarBody};
                    use lustr_metadata_encoder::{ScalarOp as P, ScalarBody as Imported};
                    match body {
                        Imported::Argument(slot) => ScalarBody::Argument(*slot),
                        Imported::Expression(ops) => ScalarBody::Expression(ops.iter().map(|&step| {
                            let (op, a, b) = match step {
                                lustr_metadata_encoder::ScalarStep::Literal(ty, bits) =>
                                    return crate::ty::defs::ScalarStep::Literal(native_scalar_type(ty), bits),
                                lustr_metadata_encoder::ScalarStep::HalfU64(a) => return crate::ty::defs::ScalarStep::HalfU64(a),
                                lustr_metadata_encoder::ScalarStep::CheckedSubU64(a, b, flag) => return crate::ty::defs::ScalarStep::CheckedSubU64(a, b, flag),
                                lustr_metadata_encoder::ScalarStep::Binary(op, a, b) => (op, a, b),
                            };
                            let op = match op {
                                P::Sub => B::Sub, P::Eq => B::Eq, P::Ne => B::Ne, P::Le => B::Le, P::Lt => B::Lt,
                                P::Ge => B::Ge, P::Gt => B::Gt, P::BitAnd => B::BitAnd, P::BitOr => B::BitOr,
                            };
                            crate::ty::defs::ScalarStep::Binary(op, a, b)
                        }).collect()),
                    }
                }),
                name: function.name.into(),
                hash: def::DefPathHash(function.path_hash),
                parameters: function.parameters.iter().map(native_input).collect(),
                result: native_scalar_type(function.result),
                symbol: leaf.function_symbol(function),
            })
            .collect();
        let identity = Identity { name: leaf.name.into(), svh: leaf.svh, suffix: leaf.filename_suffix.into() };
        let dependencies = leaf.dependencies.iter().map(|dep| Identity {
            name: dep.name.into(), svh: dep.svh, suffix: dep.filename_suffix.into(),
        }).collect();
        let code_free = projection.as_ref().map_or(leaf.code_free, |item| item.code_free);
        let constructor = |c| match c {
            lustr_metadata_encoder::StructCtor::Tuple => StructCtor::Tuple,
            lustr_metadata_encoder::StructCtor::Unit => StructCtor::Unit,
        };
        let records = leaf.records.iter().map(|record| RecordDefinition {
            layout: match record.layout {
                lustr_metadata_encoder::RecordLayout::Rust => RecordLayout::Rust,
                lustr_metadata_encoder::RecordLayout::C => RecordLayout::C,
                lustr_metadata_encoder::RecordLayout::CUnion => RecordLayout::CUnion,
            },
            constructor: record.constructor.map(constructor),
            module: record.module.map(|(name, hash, public)| (name.to_owned(), def::DefPathHash(hash), public)),
            variants: record.variants.as_ref().map(|vs| vs.iter().map(|v| VariantDefinition {
                name: v.name.into(), constructor: v.constructor.map(constructor),
                fields: v.fields.iter().map(|(name, ty)| ((*name).into(), native_field(ty))).collect(),
            }).collect()),
            name: record.name.into(),
            hash: def::DefPathHash(record.path_hash),
            methods: record.methods.iter().map(|method| ScalarFunction {
                extern_c: method.extern_c,
                module: None, const_body: None,
                name: method.name.into(),
                hash: def::DefPathHash(method.path_hash),
                parameters: method.parameters.iter().map(native_input).collect(),
                result: native_scalar_type(method.result),
                symbol: leaf.method_symbol(record.name, method),
            }).collect(),
            parameters: record.parameters.iter().map(|name| (*name).into()).collect(),
            fields: record.fields.iter().map(|(name, ty, public)| ((*name).into(), native_field(ty), *public)).collect(),
        }).collect();
        let templates = leaf.templates.iter().map(|t| {
            use crate::check::generics::Transfer;
            let transfer = if t.projected {
                Transfer::Fields(t.moves.clone())
            } else if t.inputs.len() == 1 && t.inputs[0] == t.output {
                Transfer::Argument(0)
            } else {
                use lustr_metadata_encoder::FieldType;
                match &t.output {
                    FieldType::Tuple(_) => Transfer::Tuple(t.moves.clone()),
                    FieldType::Array(..) => Transfer::Array(t.moves.clone()),
                    FieldType::Record(slot, _) => {
                        let owner = leaf.records.get(*slot as usize).ok_or("missing transfer record")?;
                        Transfer::Record(def::DefId { krate: index, hash: def::DefPathHash(owner.path_hash) }, t.moves.clone())
                    }
                    _ => return Err("invalid transfer result type"),
                }
            };
            Ok(driver::imports::TransferDefinition {
                owner: t.owner.map(def::DefPathHash), has_receiver: t.has_receiver,
                module: t.module.map(|(name, hash, public)| (name.to_owned(), def::DefPathHash(hash), public)),
                name: t.name.into(), hash: def::DefPathHash(t.path_hash),
                parameters: t.parameters.iter().map(|name| (*name).into()).collect(),
                inputs: t.inputs.iter().map(native_field).collect(), output: native_field(&t.output), transfer,
            })
        }).collect::<Result<Vec<_>, &'static str>>()?;
        let projection = projection.map(|item| {
            let definition = |(name, hash): (&str, u64)| (name.into(), def::DefPathHash(hash));
            ProjectionDefinition {
                receiver: definition(item.receiver),
                family: definition(item.family),
                item: definition(item.item),
                referent: item.referent.map(|referent| match referent {
                    lustr_metadata_encoder::ProjectionReferent::Bool => ProjectionReferent::Bool,
                    lustr_metadata_encoder::ProjectionReferent::Char => ProjectionReferent::Char,
                    lustr_metadata_encoder::ProjectionReferent::Integer(kind) => ProjectionReferent::Integer(native_integer_type(kind)),
                    lustr_metadata_encoder::ProjectionReferent::IntegerSlice(kind) => ProjectionReferent::IntegerSlice(native_integer_type(kind)),
                    lustr_metadata_encoder::ProjectionReferent::Str => ProjectionReferent::Str,
                }),
            }
        });
        let facts = Arc::new(CargoDefinitions {
            alias: request.alias.clone(),
            crate_name: identity.name.clone(),
            stable: def::StableCrateHash(leaf.stable_id),
            index,
            functions,
            imported_exports: Vec::new(), transitive: false,
            reexports: leaf.reexports.iter().map(|&(name, hash)| (name.into(), def::DefPathHash(hash))).collect(),
            constants: leaf.constants.iter().map(|c| driver::imports::ScalarConstant {
                module: c.module.map(|(name, hash, public)| (name.to_owned(), def::DefPathHash(hash), public)),
                name: c.name.into(), hash: def::DefPathHash(c.path_hash),
                ty: native_scalar_type(c.ty),
                bits: match &c.bits {
                    lustr_metadata_encoder::ConstantBits::Scalar(x) => driver::imports::ConstantBits::Scalar(*x),
                    lustr_metadata_encoder::ConstantBits::Array(xs) => driver::imports::ConstantBits::Array(xs.clone()),
                },
            }).collect(),
            aliases: leaf.aliases.iter().map(|&(name, hash, ty)|
                (name.to_owned(), def::DefPathHash(hash), native_scalar_type(ty))).collect(),
            templates, records,
            traits: leaf.traits.iter().map(|t| driver::imports::TraitDefinition {
                name: t.name.into(),
                hash: def::DefPathHash(t.path_hash),
                methods: t.methods.iter().map(|&(name, hash, ref input, ty)| {
                    let input = match *input {
                        lustr_metadata_encoder::InputType::Function { .. } => unreachable!("validated trait receiver"),
                        lustr_metadata_encoder::InputType::Value(()) => InputType::Value(()),
                        lustr_metadata_encoder::InputType::Borrow { mutable, .. } => InputType::Borrow { referent: (), mutable },
                    };
                    (name.into(), def::DefPathHash(hash), input, native_scalar_type(ty))
                }).collect(),
                implementations: t.implementations.iter().map(|imp| {
                    let subject = match imp.subject {
                        lustr_metadata_encoder::TraitSubject::Record(slot) => TraitSubject::Record(slot),
                        lustr_metadata_encoder::TraitSubject::Scalar(kind) => TraitSubject::Scalar(native_scalar_type(kind)),
                    };
                    driver::imports::TraitImplementation {
                        hash: def::DefPathHash(imp.path_hash), subject,
                        methods: imp.methods.iter().map(|method| ScalarFunction {
                            extern_c: method.extern_c,
                            module: None, const_body: None, name: method.name.into(),
                            hash: def::DefPathHash(method.path_hash),
                            parameters: method.parameters.iter().map(native_input).collect(),
                            result: native_scalar_type(method.result),
                            symbol: leaf.trait_symbol(t.name, imp.subject, method),
                        }).collect(),
                    }
                }).collect(),
            }).collect(),
            projection,
        });
        Ok(Self {
                facts,
                stamp: before,
                identity,
                requires_abort: leaf.requires_abort,
                code_free,
                dependencies,
                pending_exports: leaf.imported_exports.iter().map(|&(name, dep, slot, kind)| (name.into(), dep, slot, kind)).collect(),
                public_items: Arc::new(leaf.public_items),
                artifact_identity: path.to_str().ok_or("extern metadata path is not Unicode")?.into(),
                metadata: if from_archive { Arc::from(data) } else { bytes.clone() },
                embedded_archive: from_archive.then_some(bytes),
                scalar,
                interface_inputs: None,
        })
    }

    fn subject_kind(&self, subject: TraitSubject<ScalarType>) -> ty::TyKind {
        match subject {
            TraitSubject::Record(slot) => ty::TyKind::Adt(def::DefId {
                krate: self.facts.index, hash: self.facts.records[slot as usize].hash,
            }, ty::EMPTY_ARGS),
            TraitSubject::Scalar(kind) => kind.kind(),
        }
    }

    pub(super) fn requires_driver(&self) -> bool {
        self.interface_inputs.is_some()
    }

    pub(super) fn unchanged(&self, path: &Path) -> bool {
        stamp(path).is_ok_and(|observed| observed == self.stamp)
            && self.interface_inputs.iter().flatten().all(|(path, expected)| {
                stamp(path).is_ok_and(|actual| actual == *expected)
            })
    }

    fn callables(&self) -> impl Iterator<Item = (Option<def::DefPathHash>, Option<def::DefPathHash>, &ScalarFunction)> {
        let free = self.facts.functions.iter().map(|f| (None, None, f));
        let inherent = self.facts.records.iter().flat_map(|r| r.methods.iter().map(move |f| (Some(r.hash), None, f)));
        let implementations = self.facts.traits.iter().flat_map(move |t| t.implementations.iter()
            .flat_map(move |imp| {
                let owner = match imp.subject {
                    TraitSubject::Record(slot) => Some(self.facts.records[slot as usize].hash),
                    TraitSubject::Scalar(_) => None,
                };
                imp.methods.iter().map(move |f| (owner, Some(t.hash), f))
            }));
        free.chain(inherent).chain(implementations)
    }

    pub(super) fn has_direct_scalar_abi(&self, direct_llvm: bool) -> bool {
        let direct = |scalar| match scalar {
            ScalarType::Integer(kind) => driver::library::completion::has_direct_integer_abi(kind)
                || (direct_llvm && matches!(kind.bits(), 8 | 16)),
            ScalarType::Bool | ScalarType::Char => true,
        };
        self.callables().all(|(_, _, function)| {
            direct(function.result)
                && function.parameters.iter().all(|input| match input {
                    InputType::Function { inputs, output, .. } => direct(*output) && inputs.iter().copied().all(direct),
                    _ => input.scalar().is_some_and(direct),
                })
        })
    }

    pub(super) fn exported_symbols(&self) -> impl Iterator<Item = &str> {
        self.callables().map(|(_, _, function)| function.symbol.as_str())
    }

    fn flat_definition(&self, interner: &Interner, hash: def::DefPathHash) -> Sym {
        interner.intern(&format!("$lustr$extern${:016x}${:016x}", self.facts.stable.0, hash.0))
    }

    fn projection_fact(&self, interner: &Interner, projection: &ProjectionDefinition) -> (Sym, ImportedProjection) {
        let family = self.flat_definition(interner, projection.family.1);
        let fact = ImportedProjection {
            definition: def::DiskDefId { krate: self.facts.stable, hash: projection.item.1 },
            receiver: self.flat_definition(interner, projection.receiver.1),
            item: interner.intern(&projection.item.0),
            referent: projection.referent,
        };
        (family, fact)
    }

    /// Install the checked foreign shape before collect assigns local ADT
    /// slots. The session index never substitutes for the provider DefId.
    fn field_ty(&self, tys: &mut impl TyIntern, field: &FieldType) -> ty::Ty {
        let kind = match field {
            FieldType::Scalar(scalar) => scalar.kind(),
            FieldType::Parameter(slot) => ty::TyKind::Param(ty::ParamId(*slot)),
            FieldType::Array(element, len) => {
                let element = self.field_ty(tys, element);
                let length = tys.intern_const(ty::ConstKind::Int(*len as u128));
                ty::TyKind::Array(element, length)
            }
            FieldType::Tuple(items) if items.is_empty() => ty::TyKind::Unit,
            FieldType::Tuple(items) => {
                let elements = items.iter().map(|item| self.field_ty(tys, item)).collect::<Vec<_>>();
                ty::TyKind::Tuple(tys.intern_tys(&elements))
            }
            FieldType::Record(owner, args) => {
                let def = def::DefId { krate: self.facts.index, hash: self.facts.records[*owner as usize].hash };
                let args = args.iter().map(|arg| ty::GenericArg::Ty(self.field_ty(tys, arg))).collect::<Vec<_>>();
                ty::TyKind::Adt(def, tys.intern_args(&args))
            }
        };
        tys.intern(kind)
    }

    fn matches_field(&self, tys: &impl TyIntern, t: ty::Ty, field: &FieldType) -> bool {
        match (tys.kind(t), field) {
            (kind, FieldType::Scalar(scalar)) => kind == scalar.kind(),
            (ty::TyKind::Param(id), FieldType::Parameter(slot)) => id.0 == *slot,
            (ty::TyKind::Array(element, length), FieldType::Array(field, len)) =>
                matches!(tys.const_kind(length), ty::ConstKind::Int(n) if n == *len as u128)
                    && self.matches_field(tys, element, field),
            (ty::TyKind::Unit, FieldType::Tuple(items)) => items.is_empty(),
            (ty::TyKind::Tuple(items), FieldType::Tuple(expected)) =>
                tys.tys_of(items).len() == expected.len()
                    && tys.tys_of(items).iter().zip(expected).all(|(&t, field)| self.matches_field(tys, t, field)),
            (ty::TyKind::Adt(def, args), FieldType::Record(owner, expected)) =>
                def.krate == self.facts.index && def.hash == self.facts.records[*owner as usize].hash
                    && tys.args(args).len() == expected.len()
                    && tys.args(args).iter().zip(expected).all(|(arg, field)|
                        arg.as_ty().is_some_and(|t| self.matches_field(tys, t, field))),
            _ => false,
        }
    }

    fn type_parameters(program: &mut Program, parameters: &[String]) -> ty::Generics {
        let mut generics = ty::Generics::default();
        for (slot, name) in parameters.iter().enumerate() {
            generics.params.push(ty::ParamDef {
                name: program.interner.intern(name), kind: ty::ParamKind::Type, span: Span::default(),
            });
            let param = program.tys.intern(ty::TyKind::Param(ty::ParamId(slot as u32)));
            let args = program.tys.intern_args(&[ty::GenericArg::Ty(param)]);
            generics.predicates.push(ty::Predicate::Trait(ty::Binder::plain(ty::TraitRef {
                def: program.gx.lang.sized, args, bindings: ty::EMPTY_BINDINGS,
            })));
        }
        if !generics.params.is_empty() {
            program.gx.has_generics = true;
            program.gx.user_generics = true;
        }
        generics
    }

    fn install_record(&self, program: &mut Program, record: &RecordDefinition) -> Result<(), &'static str> {
        let def = def::DefId { krate: self.facts.index, hash: record.hash };
        let info = program.resolved.as_ref().and_then(|tables| tables.def_info.get(&def))
            .ok_or("extern struct has no original binding")?;
        if info.kind != ResKind::Adt || program.defs.get(def).is_some() || program.adt_by_def(def).is_some() {
            return Err("extern struct identity conflicts with an existing definition");
        }
        let id = ty::AdtId(program.adts.len().try_into().map_err(|_| "too many extern record definitions")?);
        if program.type_names.insert(info.flat, id).is_some() {
            return Err("extern struct name conflicts with an existing definition");
        }
        let fields: Vec<_> = record.fields.iter().map(|(name, kind, _)| collect::Field {
            name: program.interner.intern(name),
            ty: self.field_ty(&mut program.tys, kind),
            span: Span::default(),
            derive_bounds: Vec::new(),
        }).collect();
        let variants = if let Some(variants) = &record.variants {
            variants.iter().enumerate().map(|(slot, v)| collect::Variant {
                name: program.interner.intern(&v.name), shape: shape(v.constructor),
                fields: v.fields.iter().map(|(name, ty)| collect::Field {
                    name: program.interner.intern(name), ty: self.field_ty(&mut program.tys, ty),
                    span: Span::default(), derive_bounds: Vec::new(),
                }).collect(),
                disc: slot as i128, non_exhaustive: false,
            }).collect::<Vec<_>>()
        } else {
            vec![collect::Variant {
                name: info.flat, shape: shape(record.constructor), fields, disc: 0, non_exhaustive: false,
            }]
        };
        program.regions.adt_fields.insert(def, variants.iter().map(|v| v.fields.iter().map(|field| field.ty).collect()).collect());
        program.adts.push(collect::AdtDef::new(
            info.flat, record.variants.is_some(), variants, Default::default(), Span::default(), imported_repr(record), false,
        ));
        let (flat, module) = (info.flat, info.module);
        let generics = Self::type_parameters(program, &record.parameters);
        let env = crate::check::generics::elaborate_env(&mut program.tys, &program.gx.index, &generics.predicates);
        program.gx.adt_info.push((def, generics.params.len()));
        program.gx.adt_generics.push(generics.clone());
        program.gx.adt_envs.push(env);
        program.gx.adt_scopes.push(Default::default());
        program.gx.adt_instance_of.push(None);
        let mut data = ty::defs::DefData::skeleton(
            if record.variants.is_some() { ty::defs::DefKind::Enum }
            else if record.layout == RecordLayout::CUnion { ty::defs::DefKind::Union }
            else { ty::defs::DefKind::Struct },
            None, flat, ty::defs::Vis::Pub, Span::default(),
        );
        data.module = module;
        data.generics = generics;
        program.defs.insert_adt(def, id, data);
        program.tys.register_adt(def, id);
        if record.parameters.is_empty() {
            program.tys.intern(ty::TyKind::Adt(def, ty::EMPTY_ARGS));
        }
        Ok(())
    }

    fn failure(message: &str) -> Diag {
        Diag::new("L0508", Span::default(), message, "Use the actual matching Cargo metadata dependency.")
    }
}

impl Import {
    /// A transitive owner supplies definitions, never an extern-prelude name.
    pub(super) fn mount_owner(&self, tables: &mut ResolvedTables, interner: &Interner)
        -> Result<ty::defs::ModuleId, Diag>
    {
        let direct = !self.facts.transitive;
        if direct && tables.externs.iter().any(|existing| existing.owner == ty::defs::ROOT_MODULE && existing.name == self.facts.alias)
            || tables.module_defs.iter().chain(tables.def_info.keys()).any(|id| id.krate == self.facts.index)
        {
            return Err(Self::failure("extern namespace is already occupied"));
        }
        let root = tables.add_crate_root(interner.intern(&self.facts.alias));
        let root_id = def::DefId { krate: self.facts.index, hash: def::DefPathHash(self.facts.stable.0) };
        tables.module_defs[root.0 as usize] = root_id;
        if direct {
            tables.externs.push(ExternInfo {
                name: self.facts.alias.clone(),
                def: root_id,
                is_std_lib: false,
                owner: ty::defs::ROOT_MODULE,
                root_module: Some(root),
                unsupported: None,
            });
        }
        let mut modules = std::collections::BTreeMap::new();
        for (name, hash, public) in self.facts.functions.iter().filter_map(|f| f.module.as_ref())
            .chain(self.facts.constants.iter().filter_map(|c| c.module.as_ref()))
            .chain(self.facts.templates.iter().filter_map(|t| t.module.as_ref()))
            .chain(self.facts.records.iter().filter_map(|r| r.module.as_ref())) {
            let name = interner.intern(name);
            if let Some(&(previous, visibility, _)) = modules.get(hash) {
                if (previous, visibility) != (name, *public) {
                    return Err(Self::failure("inconsistent imported module identity"));
                }
                continue;
            }
            let vis = if *public { VisKind::Pub } else { VisKind::Priv };
            let module = tables.add_module(root, name, vis.clone(), Span::default());
            tables.module_defs[module.0 as usize] = def::DefId { krate: self.facts.index, hash: *hash };
            let binding = Bind { target: Target::Module(module), vis, rank: 2, def_module: root };
            if !matches!(tables.insert(root, Namespace::Type, name, binding), InsertOut::Changed) {
                return Err(Self::failure("imported module name conflicts with another binding"));
            }
            modules.insert(*hash, (name, *public, module));
        }
        let mut bind = |module, name: &str, hash, kind, namespace, namespace_index: usize| {
            let id = def::DefId { krate: self.facts.index, hash };
            let flat = self.flat_definition(interner, hash);
            let info = DefInfo { kind, flat, module, vis: VisKind::Pub };
            if tables.def_info.insert(id, info).is_some()
                || tables.flat[namespace_index].insert(flat, id).is_some()
                || !matches!(
                    tables.insert(
                        module,
                        namespace,
                        interner.intern(name),
                        Bind { target: Target::Def(id), vis: VisKind::Pub, rank: 2, def_module: module }
                    ),
                    InsertOut::Changed
                )
            {
                return Err(Self::failure("extern definition identity conflicts with an existing binding"));
            }
            let display = if module == root {
                format!("{}::{name}", self.facts.alias)
            } else {
                let owner = interner.get(tables.modules[module.0 as usize].name);
                format!("{}::{owner}::{name}", self.facts.alias)
            };
            tables.display_names.insert(flat, interner.intern(&display));
            Ok(())
        };
        for c in &self.facts.constants {
            let module = c.module.as_ref().map_or(root, |(_, hash, _)| modules[hash].2);
            bind(module, &c.name, c.hash, ResKind::Const, Namespace::Value, 1)?;
        }
        for t in &self.facts.traits {
            bind(root, &t.name, t.hash, ResKind::Trait, Namespace::Type, 0)?;
        }
        for (name, hash, _) in &self.facts.aliases {
            bind(root, name, *hash, ResKind::Alias, Namespace::Type, 0)?;
        }
        for t in &self.facts.templates {
            if t.owner.is_some() { continue; }
            let module = t.module.as_ref().map_or(root, |(_, hash, _)| modules[hash].2);
            bind(module, &t.name, t.hash, ResKind::Fn, Namespace::Value, 1)?;
        }
        for function in &self.facts.functions {
            let module = function.module.as_ref().map_or(root, |(_, hash, _)| modules[hash].2);
            bind(module, &function.name, function.hash, ResKind::Fn, Namespace::Value, 1)?;
        }
        if let Some(projection) = &self.facts.projection {
            bind(root, &projection.receiver.0, projection.receiver.1, ResKind::Adt, Namespace::Type, 0)?;
            bind(root, &projection.family.0, projection.family.1, ResKind::Trait, Namespace::Type, 0)?;
        }
        for record in &self.facts.records {
            let module = record.module.as_ref().map_or(root, |(_, hash, _)| modules[hash].2);
            bind(module, &record.name, record.hash, ResKind::Adt, Namespace::Type, 0)?;
        }
        for (alias, hash) in &self.facts.reexports {
            let id = def::DefId { krate: self.facts.index, hash: *hash };
            Self::mount_export(tables, interner, root, alias, id)?;
        }
        for record in &self.facts.records {
            let id = def::DefId { krate: self.facts.index, hash: record.hash };
            if let Some(variants) = &record.variants {
                let names = variants.iter().map(|v| interner.intern(&v.name)).collect();
                if tables.variants.insert(id, names).is_some() {
                    return Err(Self::failure("extern enum variants conflict with an existing binding"));
                }
                continue;
            }
            if let Some(kind) = record.constructor {
                let info = &tables.def_info[&id];
                let module = info.module;
                let binding = Bind { target: Target::Def(id), vis: VisKind::Pub, rank: 2, def_module: module };
                if tables.flat[1].insert(info.flat, id).is_some()
                    || !matches!(tables.insert(module, Namespace::Value, interner.intern(&record.name), binding), InsertOut::Changed)
                {
                    return Err(Self::failure("extern struct constructor conflicts with a value binding"));
                }
                if kind == StructCtor::Tuple {
                    let access = record.fields.iter().map(|(_, _, public)|
                        if *public { VisKind::Pub } else { VisKind::Priv }).collect();
                    if tables.tuple_field_vis.insert(id, (module, access)).is_some() {
                        return Err(Self::failure("extern tuple field visibility conflicts with an existing binding"));
                    }
                }
                continue;
            }
            let fields = record.fields.iter().map(|(name, _, public)| {
                (interner.intern(name), if *public { VisKind::Pub } else { VisKind::Priv })
            }).collect();
            let module = tables.def_info[&id].module;
            if tables.field_vis.insert(id, (module, fields)).is_some() {
                return Err(Self::failure("extern field visibility conflicts with an existing binding"));
            }
        }
        Ok(root)
    }

    pub(super) fn mount_export(tables: &mut ResolvedTables, interner: &Interner, root: ty::defs::ModuleId,
        alias: &str, id: def::DefId) -> Result<(), Diag>
    {
        let Some(info) = tables.def_info.get(&id) else { return Err(Self::failure("missing reexport owner")); };
        let binding = Bind { target: Target::Def(id), vis: VisKind::Pub, rank: 2, def_module: info.module };
        let ns = match info.kind {
            ResKind::Adt | ResKind::Alias => Namespace::Type,
            ResKind::Fn | ResKind::Const => Namespace::Value,
            _ => return Err(Self::failure("unrepresented extern reexport target")),
        };
        if !matches!(info.vis, VisKind::Pub)
            || !matches!(tables.insert(root, ns, interner.intern(alias), binding), InsertOut::Changed) {
            return Err(Self::failure("invalid imported reexport"));
        }
        Ok(())
    }
}

impl driver::imports::Definitions for Import {
    fn mount(&self, tables: &mut ResolvedTables, interner: &Interner) -> Result<(), Diag> {
        self.mount_owner(tables, interner).map(|_| ())
    }

    fn install(&self, program: &mut Program) -> Result<(), Vec<Diag>> {
        if program.krate == self.facts.index || program.imported_crates.values().any(|stable| *stable == self.facts.stable)
            || program.imported_crates.insert(self.facts.index, self.facts.stable).is_some() {
            return Err(vec![Self::failure("extern crate identity is already occupied")]);
        }
        for (_, hash, scalar) in &self.facts.aliases {
            let id = def::DefId { krate: self.facts.index, hash: *hash };
            let info = program.resolved.as_ref().and_then(|t| t.def_info.get(&id))
                .ok_or_else(|| vec![Self::failure("missing extern alias binding")])?;
            if info.kind != ResKind::Alias || program.defs.get(id).is_some()
                || program.aliases.insert(info.flat, program.tys.intern(scalar.kind())).is_some() {
                return Err(vec![Self::failure("conflicting extern alias")]);
            }
            let mut data = ty::defs::DefData::skeleton(ty::defs::DefKind::TypeAlias, None, info.flat,
                ty::defs::Vis::Pub, Span::default());
            data.module = info.module;
            program.defs.insert(id, data);
        }
        for c in &self.facts.constants {
            let id = def::DefId { krate: self.facts.index, hash: c.hash };
            let invalid = || vec![Self::failure("invalid imported constant binding")];
            let info = program.resolved.as_ref().and_then(|t| t.def_info.get(&id)).ok_or_else(invalid)?;
            if program.defs.get(id).is_some() || program.const_names.contains_key(&info.flat)
                || program.const_by_def(id).is_some() { return Err(invalid()); }
            let mut data = ty::defs::DefData::skeleton(ty::defs::DefKind::Const, None, info.flat,
                ty::defs::Vis::Pub, Span::default());
            data.module = info.module;
            let value = c.value().ok_or_else(invalid)?;
            let ty = c.checked_type(&mut program.tys);
            program.defs.insert(id, data);
            program.const_defs.push(id);
            program.const_names.insert(info.flat, program.consts.len() as u32);
            program.consts.push(crate::check::collect::ConstItem {
                name: info.flat, ty, value, qualif: ty::constqual::Qualif::NONE, value_fp: Default::default(),
            });
        }
        for (owner, family, function) in self.callables() {
            let id = def::DefId { krate: self.facts.index, hash: function.hash };
            let foreign = |hash| def::DefId { krate: self.facts.index, hash };
            let owner = owner.map(foreign);
            // A trait impl's nominal receiver supplies its loan type.
            // Its associated function remains attached to the trait and
            // must never be added to the inherent method lookup table.
            let parent = family.map(foreign).or(owner);
            let info = program.resolved.as_ref().and_then(|tables| tables.def_info.get(&parent.unwrap_or(id)))
                .ok_or_else(|| vec![Self::failure("extern signature has no original binding")])?;
            let name = if parent.is_some() {
                let name = program.interner.intern(&function.name);
                if program.defs.get(id).is_some() || family.is_none() && owner.is_some_and(|owner|
                    program.imported_methods.insert((owner, name), id).is_some()) {
                    return Err(vec![Self::failure("duplicate extern method identity")]);
                }
                name
            } else { info.flat };
            let mut data = ty::defs::DefData::skeleton(ty::defs::DefKind::ForeignFn, parent, name, ty::defs::Vis::Pub, Span::default());
            data.module = info.module;
            let mut params = Vec::with_capacity(function.parameters.len());
            let mut region_params = Vec::with_capacity(function.parameters.len());
            let mut names = Vec::new();
            for (i, input) in function.parameters.iter().enumerate() {
                let base = match (owner, i, input) {
                    (_, _, InputType::Function { extern_c, inputs, output }) => {
                        let types = inputs.iter().map(|s| program.tys.intern(s.kind())).collect::<Vec<_>>();
                        let types = program.tys.intern_tys(&types);
                        let output = program.tys.intern(output.kind());
                        let sig = ty::FnSig { extern_c: *extern_c, ..ty::FnSig::plain(types, output) };
                        ty::TyKind::FnPtr(program.tys.intern_sig(ty::Binder::plain(sig)))
                    }
                    (Some(owner), 0, InputType::Borrow { .. }) => ty::TyKind::Adt(owner, ty::EMPTY_ARGS),
                    (_, _, InputType::Value(s) | InputType::Borrow { referent: s, .. }) => s.kind(),
                };
                let scalar = program.tys.intern(base);
                if let InputType::Borrow { mutable, .. } = *input {
                    let m = ty::Mut::from_bool(mutable);
                    let r = ty::Region::Param(names.len() as u32);
                    names.push(format!("argument {}", i + 1));
                    params.push(program.tys.intern(ty::TyKind::Ref(ty::Region::Erased, m, scalar)));
                    region_params.push(program.tys.intern(ty::TyKind::Ref(r, m, scalar)));
                } else {
                    params.push(scalar);
                    region_params.push(scalar);
                }
            }
            let ret = program.tys.intern(function.result.kind());
            data.sig = ty::SigData::Fn { params, ret };
            data.native_linkage = Some(Box::new(ty::defs::NativeLinkage {
                extern_c: function.extern_c, const_body: function.const_body.clone(),
                id: def::DiskDefId { krate: self.facts.stable, hash: function.hash },
                symbol: function.symbol.clone(),
            }));
            program.defs.insert(id, data);
            program.regions.native_fns.insert(
                id,
                RegionSig {
                    n_univ: names.len() as u32,
                    params: region_params,
                    ret,
                    facts: Vec::new(),
                    names,
                    early: Vec::new(),
                    fn_bounds: Vec::new(),
                    trait_bounds: Vec::new(),
                    item_bounds: Vec::new(),
                    opaque_caps: None,
                    header: Vec::new(),
                    bounds: Vec::new(),
                },
            );
        }
        for record in &self.facts.records {
            self.install_record(program, record).map_err(|message| vec![Self::failure(message)])?;
        }
        // Install foreign predicates in the same index used for local
        // obligations and coherence. An import does not confer locality.
        for t in &self.facts.traits {
            use crate::traits::index::{ImplRecord, SelfHead, Synthetic, TraitRecord};
            let foreign = |hash| def::DefId { krate: self.facts.index, hash };
            let id = foreign(t.hash);
            let info = program.resolved.as_ref().and_then(|tables| tables.def_info.get(&id))
                .ok_or_else(|| vec![Self::failure("missing extern trait binding")])?;
            if info.kind != ResKind::Trait || program.defs.get(id).is_some()
                || program.gx.index.trait_record(id).is_some()
                || program.gx.trait_names.insert(info.flat, id).is_some() {
                return Err(vec![Self::failure("duplicate extern trait")]);
            }
            let span = Span::default();
            let mut record = ty::defs::DefData::skeleton(ty::defs::DefKind::Trait, None, info.flat, ty::defs::Vis::Pub, span);
            record.module = info.module;
            record.generics.params.push(ty::ParamDef { name: program.interner.intern("Self"), kind: ty::ParamKind::Type, span });
            // A caller need not declare its own generic items to require
            // method selection. Imported Self participates in that same pass.
            if !t.methods.is_empty() {
                program.gx.has_generics = true;
                program.gx.user_generics = true;
            }
            let mut methods = Vec::with_capacity(t.methods.len());
            for (name, hash, input, result) in &t.methods {
                let method = foreign(*hash);
                let name = program.interner.intern(name);
                if program.defs.get(method).is_some() { return Err(vec![Self::failure("duplicate extern trait item")]); }
                let mut data = ty::defs::DefData::skeleton(ty::defs::DefKind::AssocFn, Some(id), name, ty::defs::Vis::Pub, span);
                data.generics = record.generics.clone();
                data.module = info.module;
                let base = program.tys.intern(ty::TyKind::Param(ty::ParamId(0)));
                let (param, kind) = match *input {
                    InputType::Function { .. } => return Err(vec![Self::failure("callback trait receiver")]),
                    InputType::Value(()) => (base, crate::ast::SelfKind::Value),
                    InputType::Borrow { mutable, .. } => {
                        let ty = program.tys.intern(ty::TyKind::Ref(ty::Region::Erased, ty::Mut::from_bool(mutable), base));
                        (ty, if mutable { crate::ast::SelfKind::RefMut } else { crate::ast::SelfKind::Ref })
                    }
                };
                let ret = program.tys.intern(result.kind());
                data.sig = ty::SigData::Fn { params: vec![param], ret };
                // Use the existing AST-free signature path for checking local
                // implementations and calls through a parameter bound.
                program.gx.lang_method_sigs.insert(method, crate::check::generics::LangMethodSig {
                    self_kind: Some(kind), params: vec![param], ret, ret_borrows_from: None,
                });
                program.defs.insert(method, data);
                program.gx.traits_by_method.entry(name).or_default().push(id);
                methods.push((method, name));
            }
            program.gx.index.insert_trait(TraitRecord { def: id, name: info.flat, generics: record.generics.clone(),
                assoc_items: Vec::new(), methods, local: false, span });
            program.gx.trait_unsafe.insert(id, false);
            program.defs.insert(id, record);
            for entry in &t.implementations {
                let implementation = foreign(entry.hash);
                let subject = entry.subject;
                if program.gx.index.peek_def(implementation).is_some() || program.defs.get(implementation).is_some() {
                    return Err(vec![Self::failure("duplicate extern implementation")]);
                }
                let base = program.tys.intern(self.subject_kind(subject));
                let head = crate::traits::index::head_of(&program.tys, base, &|ty| ty)
                    .ok_or_else(|| vec![Self::failure("unknown extern implementation head")])?;
                let args = program.tys.intern_args(&[ty::GenericArg::Ty(base)]);
                let imp = program.gx.index.insert_impl(ImplRecord {
                    def: implementation, trait_def: id,
                    trait_ref: ty::TraitRef { def: id, args, bindings: ty::EMPTY_BINDINGS },
                    generics: ty::Generics::default(), assoc_tys: Vec::new(), assoc_consts: Vec::new(),
                    items: entry.methods.iter().map(|f| foreign(f.hash)).collect(),
                    synthetic: Synthetic::None, local: false, span,
                    head, blanket: None,
                });
                if let SelfHead::Adt(owner) = head { program.gx.index.name_adts(imp, &[owner]); }
            }
        }
        for t in &self.facts.templates {
            let id = def::DefId { krate: self.facts.index, hash: t.hash };
            let parent = t.owner.map(|hash| def::DefId { krate: self.facts.index, hash });
            let info = program.resolved.as_ref().and_then(|tables| tables.def_info.get(&parent.unwrap_or(id)))
                .ok_or_else(|| vec![Self::failure("template binding missing")])?;
            let kind = if parent.is_some() { ResKind::Adt } else { ResKind::Fn };
            if info.kind != kind || program.defs.get(id).is_some() {
                return Err(vec![Self::failure("conflicting template identity")]);
            }
            let name = if let Some(owner) = parent {
                let name = program.interner.intern(&t.name);
                if program.imported_methods.insert((owner, name), id).is_some() {
                    return Err(vec![Self::failure("duplicate extern associated template")]);
                }
                name
            } else { info.flat };
            let kind = if t.has_receiver { ty::defs::DefKind::Method } else { ty::defs::DefKind::ForeignFn };
            let mut data = ty::defs::DefData::skeleton(kind, parent, name, ty::defs::Vis::Pub, Span::default());
            data.module = info.module;
            data.generics = Self::type_parameters(program, &t.parameters);
            data.sig = ty::SigData::Fn {
                params: t.inputs.iter().map(|ty| self.field_ty(&mut program.tys, ty)).collect(),
                ret: self.field_ty(&mut program.tys, &t.output),
            };
            data.transfer = Some(Box::new(t.transfer.clone()));
            program.defs.insert(id, data);
        }
        if let Some(projection) = &self.facts.projection {
            let (family, fact) = self.projection_fact(&program.interner, projection);
            program.gx.imported_projections.get_or_insert_with(Default::default).entry(family).or_default().push(fact);
        }
        self.validate_checked(program).map_err(|reason| vec![Self::failure(&reason)])
    }

    fn validate_checked(&self, program: &Program) -> Result<(), String> {
        if program.imported_crates.get(&self.facts.index) != Some(&self.facts.stable) {
            return Err("checked extern crate identity changed".into());
        }
        for t in &self.facts.traits {
            let foreign = |hash| def::DefId { krate: self.facts.index, hash };
            let id = foreign(t.hash);
            let checked = program.gx.index.trait_record(id).ok_or("missing imported trait")?;
            if checked.local || program.gx.trait_names.get(&checked.name) != Some(&id) {
                return Err("imported trait binding changed".into());
            }
            if checked.methods.iter().copied().ne(t.methods.iter().map(|(name, hash, _, _)| (foreign(*hash), program.interner.intern(name)))) {
                return Err("imported trait requirements changed".into());
            }
            for entry in &t.implementations {
                let rec = program.gx.index.peek_def(foreign(entry.hash)).ok_or("missing imported implementation")?;
                if rec.local || rec.trait_def != id || program.tys.kind(rec.self_ty(&program.tys)) != self.subject_kind(entry.subject)
                    || rec.items.iter().copied().ne(entry.methods.iter().map(|f| foreign(f.hash))) {
                    return Err("imported implementation changed".into());
                }
            }
        }
        for (_, hash, scalar) in &self.facts.aliases {
            let id = def::DefId { krate: self.facts.index, hash: *hash };
            let flat = self.flat_definition(&program.interner, *hash);
            if program.defs.get(id).is_none_or(|d| d.name != flat || d.kind != ty::defs::DefKind::TypeAlias)
                || program.aliases.get(&flat).is_none_or(|&t| program.tys.kind(t) != scalar.kind()) {
                return Err("checked alias differs from its metadata".into());
            }
        }
        for c in &self.facts.constants {
            let id = def::DefId { krate: self.facts.index, hash: c.hash };
            let flat = self.flat_definition(&program.interner, c.hash);
            let slot = *program.const_names.get(&flat).ok_or("missing imported constant")? as usize;
            let value = program.consts.get(slot).ok_or("missing imported constant value")?;
            if program.const_defs.get(slot) != Some(&id) || value.name != flat
                || !c.matches(&program.tys, value.ty, &value.value)
                || value.qualif != ty::constqual::Qualif::NONE {
                return Err("checked imported constant changed".into());
            }
        }
        for t in &self.facts.templates {
            let id = def::DefId { krate: self.facts.index, hash: t.hash };
            let (inputs, output, generic, transfer) = program.native_template(id).ok_or("extern generic signature missing")?;
            let data = program.defs.get(id).ok_or("missing template definition")?;
            if (data.kind == ty::defs::DefKind::Method) != t.has_receiver
                || data.parent != t.owner.map(|hash| def::DefId { krate: self.facts.index, hash })
                || data.parent.is_some_and(|owner| program.interner.get(data.name) != t.name
                    || program.imported_methods.get(&(owner, data.name)) != Some(&id))
                || transfer != &t.transfer || inputs.len() != t.inputs.len()
                || generic.params.iter().map(|p| program.interner.get(p.name)).ne(t.parameters.iter().map(String::as_str))
                || inputs.iter().zip(&t.inputs).any(|(&ty, input)| !self.matches_field(&program.tys, ty, input))
                || !self.matches_field(&program.tys, output, &t.output) {
                return Err("extern template differs from its metadata".into());
            }
        }
        for (owner, family, function) in self.callables() {
            let id = def::DefId { krate: self.facts.index, hash: function.hash };
            if let Some(family) = family && program.defs.get(id).and_then(|data| data.parent)
                != Some(def::DefId { krate: self.facts.index, hash: family }) {
                return Err("extern trait method identity changed".into());
            }
            if let Some(hash) = owner && family.is_none() {
                let owner = def::DefId { krate: self.facts.index, hash };
                if program.imported_methods.get(&(owner, program.interner.intern(&function.name))) != Some(&id) {
                    return Err("extern method receiver changed".into());
                }
            }
            let (params, ret, linkage) = program.native_fn(id).ok_or("checked extern signature is absent")?;
            if params.len() != function.parameters.len()
                || params.iter().zip(&function.parameters).enumerate().any(|(i, (&id, kind))| match *kind {
                    InputType::Function { extern_c, ref inputs, output } => {
                        let ty::TyKind::FnPtr(index) = program.tys.kind(id) else { return true; };
                        let binder = program.tys.sig(index);
                        let sig = binder.value;
                        binder.count != 0 || sig.is_unsafe || sig.extern_c != extern_c
                            || program.tys.kind(sig.output) != output.kind()
                            || program.tys.tys_of(sig.inputs).iter().map(|&t| program.tys.kind(t)).ne(inputs.iter().map(|s| s.kind()))
                    }
                    InputType::Value(s) => program.tys.kind(id) != s.kind(),
                    InputType::Borrow { mutable, referent } => !matches!(program.tys.kind(id),
                        ty::TyKind::Ref(ty::Region::Erased, m, inner)
                            if m.is_mut() == mutable && program.tys.kind(inner) == match (owner, i) {
                                (Some(hash), 0) => ty::TyKind::Adt(def::DefId { krate: self.facts.index, hash }, ty::EMPTY_ARGS),
                                _ => referent.kind(),
                            }),
                })
                || program.tys.kind(ret) != function.result.kind()
                || linkage.id.krate != self.facts.stable
                || linkage.id.hash != function.hash
                || linkage.extern_c != function.extern_c
                || linkage.const_body != function.const_body
                || linkage.symbol != function.symbol
            {
                return Err("checked extern signature or linkage changed".into());
            }
        }
        for record in &self.facts.records {
            let def = def::DefId { krate: self.facts.index, hash: record.hash };
            let id = program.adt_by_def(def).ok_or("checked extern record is absent")?;
            let adt = program.adt(id);
            let tables = program.resolved.as_ref().ok_or("checked extern resolver absent")?;
            if program.tys.local_adt_of(def) != Some(id) || program.def_of_adt(id) != def
                || adt.name != self.flat_definition(&program.interner, record.hash) || adt.is_enum != record.variants.is_some()
                || adt.non_exhaustive || adt.repr != imported_repr(record)
                || program.gx.adt_info[id.0 as usize] != (def, record.parameters.len())
                || program.gx.adt_generics[id.0 as usize].params.iter().map(|p| program.interner.get(p.name))
                    .ne(record.parameters.iter().map(String::as_str))
            {
                return Err("checked extern type identity or representation changed".into());
            }
            if let Some(variants) = &record.variants {
                if !record.fields.is_empty() || !record.methods.is_empty()
                    || adt.variants.len() != variants.len()
                    || tables.variants.get(&def).is_none_or(|vs| vs.iter().copied().ne(adt.variants.iter().map(|v| v.name)))
                    || adt.variants.iter().zip(variants).enumerate().any(|(slot, (variant, v))|
                        program.interner.get(variant.name) != v.name || variant.disc != slot as i128
                            || variant.shape != shape(v.constructor) || variant.non_exhaustive
                            || variant.fields.len() != v.fields.len()
                            || variant.fields.iter().zip(&v.fields).any(|(f, (name, ty))|
                                program.interner.get(f.name) != name || !self.matches_field(&program.tys, f.ty, ty)))
                {
                    return Err("checked extern enum variants changed".into());
                }
                continue;
            }
            let [variant] = adt.variants.as_slice() else { return Err("extern struct variant count changed".into()); };
            let info = tables.def_info.get(&def).ok_or("missing extern record owner")?;
            let named = tables.field_vis.get(&def);
            let tuple = tables.tuple_field_vis.get(&def);
            let valid_access = match (record.constructor, named, tuple) {
                (None, Some((owner, fields)), None) => *owner == info.module && fields.len() == record.fields.len(),
                (Some(StructCtor::Tuple), None, Some((owner, fields))) => *owner == info.module && fields.len() == record.fields.len(),
                (Some(StructCtor::Unit), None, None) => record.fields.is_empty(),
                _ => false,
            };
            if !valid_access || variant.shape != shape(record.constructor)
                || record.constructor.is_some() && tables.flat[1].get(&info.flat) != Some(&def)
                || variant.fields.len() != record.fields.len()
                || variant.fields.iter().zip(&record.fields).enumerate().any(|(slot, (field, (name, ty, public)))| {
                    let access = tuple.and_then(|(_, fields)| fields.get(slot))
                        .or_else(|| named.and_then(|(_, fields)| fields.get(&field.name)));
                    !matches!((*public, access), (true, Some(VisKind::Pub)) | (false, Some(VisKind::Priv)))
                        || program.interner.get(field.name) != name || !self.matches_field(&program.tys, field.ty, ty)
                })
            {
                return Err("checked extern struct or its fields changed".into());
            }
        }
        if let Some(projection) = &self.facts.projection {
            let (family, expected) = self.projection_fact(&program.interner, projection);
            if !program.gx.imported_projections.as_ref().and_then(|map| map.get(&family)).is_some_and(|facts| {
                facts.iter().any(|fact| fact.definition == expected.definition
                    && fact.receiver == expected.receiver && fact.item == expected.item
                    && fact.referent == expected.referent)
            }) {
                return Err("checked projection differs from the imported definition".into());
            }
        }
        Ok(())
    }

    fn cargo_crate_name(&self) -> Option<&str> {
        Some(&self.facts.crate_name)
    }
    fn dependencies(&self) -> Vec<driver::imports::Dependency> {
        vec![driver::imports::Dependency {
            identity: self.artifact_identity.clone(),
            contents: self.embedded_archive.as_ref().unwrap_or(&self.metadata).clone(),
        }]
    }
    fn take_emission(&self) -> Result<Box<dyn driver::imports::Emission + 'static>, String> {
        Err("Cargo links the imported library artifacts at their final consumer".into())
    }
}

fn imported_repr(record: &RecordDefinition) -> ty::layout::Repr {
    use ty::layout::ReprKind;
    let kind = match record.layout {
        RecordLayout::Rust => ReprKind::Default,
        RecordLayout::C => ReprKind::C,
        RecordLayout::CUnion => ReprKind::CUnion,
    };
    ty::layout::Repr { kind, ..Default::default() }
}
