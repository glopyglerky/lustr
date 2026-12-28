//! Imported semantic definitions for one owned native request.
//!
//! The provider installs resolved definitions before collection checks any
//! initializer or body. It supplies actual compiler facts, never declarations
//! generated as source. Retained owners bind validated declaration inputs to
//! native read replay and keep the exact dependency bytes for artifact use.
//! Disk-cache restoration of imported generations remains unavailable.

use std::sync::Arc;

use crate::{check::{collect::Program, generics::ProjectionReferent}, def, diag::Diag, intern::Interner, resolve::imports::ResolvedTables, ty};

/// An immutable metadata, compiler, or object input consumed by the provider.
#[derive(PartialEq, Eq)]
pub struct Dependency {
    pub identity: String,
    pub contents: Arc<[u8]>,
}

/// The checked declarations the Cargo metadata reader mounts for an executable.
/// Only independently decoded scalar CTFE operations cross this boundary.
#[derive(PartialEq, Eq)]
pub struct CargoDefinitions {
    pub alias: String,
    pub crate_name: String,
    pub stable: def::StableCrateHash,
    pub index: def::CrateId,
    pub functions: Vec<ScalarFunction>,
    pub records: Vec<RecordDefinition>,
    pub projection: Option<ProjectionDefinition>,
}

/// A nominal type with default representation. Order, names and exact
/// scalar identities all participate in the retained declaration generation.
#[derive(PartialEq, Eq)]
pub struct RecordDefinition {
    pub name: String,
    pub hash: def::DefPathHash,
    pub parameters: Vec<String>,
    pub fields: Vec<(String, FieldType)>,
    pub methods: Vec<ScalarFunction>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum FieldType {
    Scalar(ScalarType),
    Tuple(Vec<FieldType>),
    Parameter(u32),
    /// Position in this provider's record inventory, never a local AdtId.
    Record(u32, Vec<FieldType>),
}

/// A validated nongeneric receiver and an associated lifetime mapped to a
/// shared reference. A missing implementation is itself a fact.
#[derive(PartialEq, Eq)]
pub struct ProjectionDefinition {
    pub receiver: (String, def::DefPathHash),
    pub family: (String, def::DefPathHash),
    pub item: (String, def::DefPathHash),
    pub referent: Option<ProjectionReferent>,
}

/// Cross-crate signatures cannot retain a body-local type ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarType {
    Integer(ty::IntTy),
    Bool,
    Char,
}

impl ScalarType {
    pub fn kind(self) -> ty::TyKind {
        match self {
            Self::Integer(kind) => ty::TyKind::Int(kind),
            Self::Bool => ty::TyKind::Bool,
            Self::Char => ty::TyKind::Char,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Integer(kind) => kind.name(),
            Self::Bool => "bool",
            Self::Char => "char",
        }
    }

    pub fn needs_llvm_abi(self) -> bool {
        match self {
            Self::Integer(kind) => kind.bits() < 32,
            Self::Bool => true,
            Self::Char => false,
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct ScalarFunction {
    pub const_body: Option<ty::defs::ScalarBody>,
    pub name: String,
    pub hash: def::DefPathHash,
    pub parameters: Vec<ScalarType>,
    pub result: ScalarType,
    pub symbol: String,
}

/// Inputs that affect the current checked declarations. Providers without a
/// complete representation of their facts conservatively use exact bytes.
#[derive(PartialEq, Eq)]
pub(crate) enum Generation {
    Inputs(Vec<Dependency>),
    Cargo(Vec<Arc<CargoDefinitions>>),
}

/// Native-supported work whose joined context/profile is not implemented by
/// this first import seam. It is not invalid Rust or an emission failure.
#[derive(Debug)]
pub struct Unintegrated(pub &'static str);

/// Owned code generation for one already checked imported request. The plan
/// contains no borrowed compiler arenas and is consumed exactly once by Build.
/// Checking or abandoning a prepared request drops it without executing it.
pub trait Emission: Send {
    fn emit(self: Box<Self>) -> Result<Vec<std::sync::Arc<[u8]>>, String>;
}

/// Facts and code belonging to an authoritative imported compiler context.
/// The provider must finish semantic/ABI admission before publishing a def.
/// A provider error is a compiler failure, never a complementary fallback.
pub trait Definitions {
    /// An executable must issue direct Rust ABI calls for these imports.
    fn requires_import_llvm(&self) -> bool { false }
    /// Name decoded from an artifact supplied for an actual Cargo unit.
    fn cargo_crate_name(&self) -> Option<&str> { None }
    fn cargo_extern_matches(&self, _alias: &str, _name: &str) -> bool { false }
    fn mount(&self, tables: &mut ResolvedTables, interner: &Interner) -> Result<(), Diag>;
    fn install(&self, program: &mut Program) -> Result<(), Vec<Diag>>;
    /// Validate the installed semantic facts without executing an emitter.
    fn validate_checked(&self, program: &Program) -> Result<(), String>;
    fn dependencies(&self) -> Vec<Dependency>;
    /// Validated definitions actually exposed to this executable's checker.
    /// Exact metadata and archive inputs remain bound to artifact publication.
    fn cargo_definitions(&self) -> Option<Vec<Arc<CargoDefinitions>>> { None }
    /// Optional procedural macro service for the selected input crate.
    fn procedural_macros(&self) -> Option<Arc<dyn crate::expand::ProceduralMacros>> { None }
    /// The provider validated declarations without loading executable objects.
    fn metadata_only(&self) -> bool { false }
    /// Transfer the immutable, single-use plan after semantic validation.
    /// Constructing or taking the plan must not emit code or materialize objects.
    fn take_emission(&self) -> Result<Box<dyn Emission + 'static>, String>;
}
