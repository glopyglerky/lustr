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
    pub constants: Vec<ScalarConstant>,
    pub reexports: Vec<(String, def::DefPathHash)>,
    /// The original owner is resolved before retaining a declaration generation.
    pub imported_exports: Vec<(String, def::DefId)>,
    pub transitive: bool,
    pub aliases: Vec<(String, def::DefPathHash, ScalarType)>,
    pub templates: Vec<TransferDefinition>,
    pub records: Vec<RecordDefinition>,
    pub traits: Vec<TraitDefinition>,
    pub projection: Option<ProjectionDefinition>,
}

/// The value participates in the retained declaration generation, even when
/// the provider's exported names and type signatures did not change.
#[derive(PartialEq, Eq)]
pub struct ScalarConstant {
    pub module: Option<(String, def::DefPathHash, bool)>,
    pub name: String,
    pub hash: def::DefPathHash,
    pub ty: ScalarType,
    pub bits: ConstantBits,
}

impl ScalarConstant {
    pub(crate) fn checked_type(&self, tys: &mut impl ty::TyIntern) -> ty::Ty {
        let element = tys.intern(self.ty.kind());
        let ConstantBits::Array(items) = &self.bits else { return element; };
        let length = tys.intern_const(ty::ConstKind::Int(items.len() as u128));
        tys.intern(ty::TyKind::Array(element, length))
    }

    pub(crate) fn matches(&self, tys: &impl ty::TyIntern, t: ty::Ty, value: &ty::consteval::ConstValue) -> bool {
        use ty::consteval::ConstValue;
        match (&self.bits, tys.kind(t), value) {
            (ConstantBits::Array(bits), ty::TyKind::Array(element, len), ConstValue::Aggregate(items)) =>
                tys.kind(element) == self.ty.kind() && bits.len() == items.len()
                && matches!(tys.const_kind(len), ty::ConstKind::Int(n) if n == bits.len() as u128)
                && bits.iter().zip(items).all(|(&bits, value)| self.element(bits).as_ref() == Some(value)),
            (ConstantBits::Scalar(bits), kind, value) =>
                kind == self.ty.kind() && self.element(*bits).as_ref() == Some(value),
            _ => false,
        }
    }

    pub(crate) fn value(&self) -> Option<ty::consteval::ConstValue> {
        match &self.bits {
            ConstantBits::Scalar(bits) => self.element(*bits),
            ConstantBits::Array(items) => Some(ty::consteval::ConstValue::Aggregate(
                items.iter().map(|&bits| self.element(bits)).collect::<Option<_>>()?)),
        }
    }

    fn element(&self, bits: u64) -> Option<ty::consteval::ConstValue> {
        use ty::consteval::{ConstValue, truncate_to_int};
        match self.ty {
            ScalarType::Integer(kind) if kind.bits() <= 64 && (bits as u128) < 1u128 << kind.bits() =>
                Some(ConstValue::Int(truncate_to_int(i128::from(bits), kind))),
            ScalarType::Char => Some(ConstValue::Char(char::from_u32(bits.try_into().ok()?)?)),
            ScalarType::Bool if bits <= 1 => Some(ConstValue::Bool(bits != 0)),
            _ => None,
        }
    }
}

/// The independently decoded runtime MIR participates in retained
/// generation equality even when its entire signature is unchanged.
#[derive(PartialEq, Eq)]
pub struct TransferDefinition {
    pub has_receiver: bool,
    pub owner: Option<def::DefPathHash>,
    pub module: Option<(String, def::DefPathHash, bool)>,
    pub name: String,
    pub hash: def::DefPathHash,
    pub parameters: Vec<String>,
    pub inputs: Vec<FieldType>,
    pub output: FieldType,
    pub transfer: crate::check::generics::Transfer,
}

/// A nominal type with its checked representation. Order, names and exact
/// scalar identities all participate in the retained declaration generation.
#[derive(PartialEq, Eq)]
pub struct RecordDefinition {
    pub layout: RecordLayout,
    pub constructor: Option<StructCtor>,
    /// Variants and their fields retain the original declaration order.
    pub variants: Option<Vec<VariantDefinition<String>>>,
    pub module: Option<(String, def::DefPathHash, bool)>,
    pub name: String,
    pub hash: def::DefPathHash,
    pub parameters: Vec<String>,
    /// Declaration order, type and public visibility. A private field is
    /// accessible only from the defining module and its descendants.
    pub fields: Vec<(String, FieldType, bool)>,
    pub methods: Vec<ScalarFunction>,
}

#[path = "field_type.rs"]
mod field_type;
pub use field_type::{RecordLayout, ConstantBits, FieldType, InputType, MAX_CONSTANT_ELEMENTS, StructCtor, TraitSubject, VariantDefinition, linear_transfer};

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
pub struct TraitDefinition {
    pub name: String,
    pub hash: def::DefPathHash,
    pub methods: Vec<(String, def::DefPathHash, InputType<()>, ScalarType)>,
    pub implementations: Vec<TraitImplementation>,
}

#[derive(PartialEq, Eq)]
pub struct TraitImplementation {
    pub hash: def::DefPathHash,
    pub subject: TraitSubject<ScalarType>,
    pub methods: Vec<ScalarFunction>,
}

#[derive(PartialEq, Eq)]
pub struct ScalarFunction {
    pub extern_c: bool,
    pub module: Option<(String, def::DefPathHash, bool)>,
    pub const_body: Option<ty::defs::ScalarBody>,
    pub name: String,
    pub hash: def::DefPathHash,
    pub parameters: Vec<InputType<ScalarType>>,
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

/// Hold the actual checked allocation alive until the link finishes. Archive
/// members share their immutable dependency bytes, including across retained
/// builds. No borrowed compiler arena or mutable filesystem path is retained.
#[derive(Clone)]
pub struct ImportedObject {
    bytes: Arc<[u8]>,
    range: std::ops::Range<usize>,
}

impl ImportedObject {
    pub(crate) fn member(bytes: &Arc<[u8]>, (offset, size): (u64, u64)) -> Result<Self, String> {
        let invalid = "invalid imported object range";
        let start = usize::try_from(offset).map_err(|_| invalid)?;
        let end = usize::try_from(offset.checked_add(size).ok_or(invalid)?).map_err(|_| invalid)?;
        // A thin archive has no owned object bytes.
        if start == 0 || start >= end || end > bytes.len() { return Err(invalid.into()); }
        Ok(Self { bytes: bytes.clone(), range: start..end })
    }
}

impl From<Arc<[u8]>> for ImportedObject {
    fn from(bytes: Arc<[u8]>) -> Self {
        Self { range: 0..bytes.len(), bytes }
    }
}

impl AsRef<[u8]> for ImportedObject {
    fn as_ref(&self) -> &[u8] { &self.bytes[self.range.clone()] }
}

#[cfg(test)]
#[test]
fn imported_member_borrows_its_checked_archive_until_last_use() {
    let bytes: Arc<[u8]> = Arc::from(&b"!firstsecond"[..]);
    let first = ImportedObject::member(&bytes, (1, 5)).unwrap();
    let second = ImportedObject::member(&bytes, (6, 6)).unwrap();
    assert_eq!(first.as_ref().as_ptr(), bytes[1..].as_ptr());
    for range in [(0, 1), (1, 0), (6, 7), (u64::MAX, 2)] {
        assert!(ImportedObject::member(&bytes, range).is_err());
    }
    drop(bytes);
    assert_eq!(first.as_ref(), b"first");
    drop(first);
    assert_eq!(second.as_ref(), b"second");
}

/// Owned code generation for one already checked imported request. The plan
/// contains no borrowed compiler arenas and is consumed exactly once by Build.
/// Checking or abandoning a prepared request drops it without executing it.
pub trait Emission: Send {
    fn emit(self: Box<Self>) -> Result<Vec<ImportedObject>, String>;
}

/// Facts and code belonging to an authoritative imported compiler context.
/// The provider must finish semantic/ABI admission before publishing a def.
/// A provider error is a compiler failure, never a complementary fallback.
pub trait Definitions {
    /// Direct Cargo metadata inputs opened and retained during admission.
    /// Excludes transitive graph search, host macros and archive code.
    fn direct_metadata_work(&self) -> (usize, usize) { (0, 0) }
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
