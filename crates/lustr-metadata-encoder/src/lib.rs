//! Source-owned metadata serialization for a completed native scalar library.
//!
//! This crate does not parse or accept Rust programs. Its separate research
//! caller owns a private native completion token and emitted object, and
//! converts their immutable facts into `Input`. The authored public retained scalar-library caller
//! shares that producer; qualification remains source-bound.
//! The encoder checks the supplied inventory and
//! preserves the pinned Rust metadata schema. It does not contain a Rust
//! frontend, type checker, MIR builder, compiler driver, or fallback route.

#![no_std]
#[macro_use]
extern crate alloc;
#[cfg(test)]
extern crate std;

mod encode;
mod extern_metadata;
mod identity;
mod sdk;
mod table;
mod upstream {
    #![allow(dead_code)]
    pub(crate) mod codec;
    pub(crate) mod int_overflow;
    pub(crate) mod leb128;
    pub(crate) mod mem_encoder;
    pub(crate) mod schema;
    pub(crate) mod stable_hash;
    pub(crate) mod odht_writer;
    pub(crate) mod odht_groups;
    pub(crate) mod predefined_symbols;
}

use alloc::{collections::{BTreeMap, BTreeSet}, string::String, vec::Vec};

pub use extern_metadata::{
    ProjectionDefinitions, PublicKind, ScalarCrate, archive_metadata_matches, archive_metadata_matches_for_target, archive_object_members,
    read_cargo_crate, read_executable_crate, read_link_crate, read_scalar_crate,
};
pub use sdk::{ScalarImport, Sdk, SdkDependency};

pub const RUST_REVISION: &str = "5b7b37aefcb5b2fba3c2392bc9065b9e4602d494";
pub const TARGET: &str = "x86_64-unknown-linux-gnu";

/// Target identity is a property of the authenticated SDK, never the build host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetadataTarget { LinuxX86_64, DarwinArm64 }
impl MetadataTarget {
    pub const fn triple(self) -> &'static str {
        match self { Self::LinuxX86_64 => TARGET, Self::DarwinArm64 => "aarch64-apple-darwin" }
    }
    pub fn from_triple(value: &str) -> Option<Self> {
        match value { TARGET => Some(Self::LinuxX86_64), "aarch64-apple-darwin" => Some(Self::DarwinArm64), _ => None }
    }
}

/// Native identities are retained verbatim. They are never cast into Rust IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeId {
    pub krate: u64,
    pub path: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub file: u32,
    pub lo: u32,
    pub hi: u32,
}

#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: String,
    pub span: Span,
    pub ty: InputType<ScalarType>,
}

pub struct TraitMethod {
    pub input: InputType<()>,
    pub definition: NamedDefinition,
    pub receiver: Span,
    pub result: ScalarType,
}

pub struct Trait {
    pub methods: Vec<TraitMethod>,
    pub definition: NamedDefinition,
    pub implementations: Vec<(TraitSubject<ScalarType>, Span)>,
}

pub struct Reexport {
    pub definition: NamedDefinition,
    pub target: ExportTarget,
}

#[derive(Clone, Copy)]
pub enum ExportTarget {
    Function(NativeId),
    Constant(usize),
    Record(usize),
    Alias(usize),
    ImportedItem(NativeId),
}

/// A checked, evaluated root constant with no runtime initializer.
#[derive(Clone, Debug)]
pub struct Constant {
    pub public: bool,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub ty: ScalarType,
    pub bits: ConstantBits,
    pub type_span: Span,
    pub value_span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumVariant {
    pub constructor: Option<StructCtor>,
    pub fields: Vec<RecordField>,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
}

impl EnumVariant {
    fn width(&self) -> usize { 1 + usize::from(self.constructor.is_some()) + self.fields.len() }
}

impl Record {
    fn width(&self) -> usize {
        1 + usize::from(self.constructor.is_some()) + self.fields.len() + self.parameters.len() + self.variants.as_ref().map_or(0, |vs| vs.iter().map(EnumVariant::width).sum())
    }
}

#[derive(Clone, Debug)]
pub struct Alias {
    pub public: bool,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub ty: ScalarType,
}

/// A checked, effect-free generic transfer. Moves map destination
/// fields to argument positions, independently of the argument names.
#[derive(Clone, Debug)]
pub struct Template {
    /// Leading parameters bound once by the declaring impl.
    pub inherited: usize,
    /// Inherent items belong to their impl, never to the file's value namespace.
    pub implementation: Option<(String, Span)>,
    pub id: NativeId,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub parameters: Vec<NamedDefinition>,
    pub inputs: Vec<(String, Span, FieldType)>,
    pub output: FieldType,
    pub result_span: Span,
    pub projected: bool,
    pub moves: Vec<u32>,
}

/// Check substitution and linearity both before serialization and after
/// independent decoding. Compare by reference so nested substitutions
/// cannot expand into unbounded cloned type trees.
fn valid_transfer(
    projected: bool, arity: usize, inputs: &[&FieldType], output: &FieldType, moves: &[u32],
    records: &[(usize, Option<Vec<&FieldType>>)],
) -> bool {
    use FieldType::*;
    fn fits(t: &FieldType, arity: usize, records: &[(usize, Option<Vec<&FieldType>>)], depth: usize) -> bool {
        if depth > 64 { return false; }
        match t {
            Scalar(_) => true,
            Parameter(slot) => (*slot as usize) < arity,
            Record(slot, args) => records.get(*slot as usize).is_some_and(|r| r.0 == args.len())
                && args.iter().all(|t| fits(t, arity, records, depth + 1)),
            Array(t, _) => fits(t, arity, records, depth + 1),
            Tuple(ts) => ts.iter().all(|t| fits(t, arity, records, depth + 1)),
        }
    }
    fn same(field: &FieldType, input: &FieldType, args: &[FieldType]) -> bool {
        match (field, input) {
            (Parameter(n), ty) => args.get(*n as usize) == Some(ty),
            (Scalar(a), Scalar(b)) => a == b,
            (Array(a, n), Array(b, m)) => n == m && same(a, b, args),
            (Record(i, _), Record(j, _)) if i != j => false,
            (Tuple(a), Tuple(b)) | (Record(_, a), Record(_, b)) =>
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b, args)),
            _ => false,
        }
    }
    if !(1..=16).contains(&arity)
        || !fits(output, arity, records, 0) || !inputs.iter().all(|t| fits(t, arity, records, 0)) {
        return false;
    }
    if projected {
        let [Record(slot, args)] = inputs else { return false; };
        let Some(fields) = &records[*slot as usize].1 else { return false; };
        if !field_type::linear_transfer(moves, fields.len()) { return false; }
        if fields.len() == 1 { return same(fields[0], output, args); }
        let Tuple(result) = output else { return false; };
        return result.len() == fields.len() && result.iter().zip(moves)
            .all(|(ty, &slot)| same(fields[slot as usize], ty, args));
    }
    if !field_type::linear_transfer(moves, inputs.len()) { return false; }
    if moves == [0] && inputs[0] == output { return true; }
    match output {
        // Structural fields already refer to the function's own binders.
        Tuple(fields) => fields.len() == moves.len() && fields.iter().zip(moves)
            .all(|(field, &slot)| field == inputs[slot as usize]),
        Array(element, count) => *count == moves.len() as u64
            && inputs.iter().all(|&input| input == element.as_ref()),
        Record(owner, args) => {
            let Some(fields) = &records[*owner as usize].1 else { return false; };
            fields.len() == moves.len() && fields.iter().zip(moves).all(|(field, &slot)|
                same(field, inputs[slot as usize], args))
        }
        _ => false,
    }
}

/// A public nominal definition. Some(variants) is an enum,
/// including an empty enum. Structs may also have a constructor value.
#[derive(Clone, Debug)]
pub struct Record {
    pub layout: RecordLayout,
    pub must_use: Option<Span>,
    pub constructor: Option<StructCtor>,
    pub variants: Option<Vec<EnumVariant>>,
    pub docs: Vec<DocComment>,
    pub definition: NamedDefinition,
    pub parameters: Vec<NamedDefinition>,
    pub fields: Vec<RecordField>,
}

/// A safe field in declaration order. Private fields are restricted to the defining module.
#[derive(Clone, Debug)]
pub struct RecordField {
    pub docs: Vec<DocComment>,
    pub public: bool,
    pub definition: NamedDefinition,
    pub ty: FieldType,
}

#[path = "../../../compiler/native/src/driver/field_type.rs"]
mod field_type;
pub use field_type::{RecordLayout, ConstantBits, FieldType, InputType, StructCtor, TraitSubject, VariantDefinition};

const MAX_FIELD_NODES: usize = 65_535;
const MAX_FIELD_DEPTH: usize = 64;

/// Every admitted field is stored by value. Prove that the record graph
/// is finite before using its parameter variance or interning its types.
/// Apply the same checks to the encoder input and the decoded inventory.
fn valid_fields(records: &[(usize, Vec<&FieldType>)]) -> bool {
    let mut budget = MAX_FIELD_NODES;
    let mut parents = vec![Vec::new(); records.len()];
    let mut remaining = vec![0usize; records.len()];
    let mut pending = Vec::new();
    for (id, (arity, fields)) in records.iter().enumerate() {
        if *arity > 16 { return false; }
        let mut used = 0u32;
        let mut stack: Vec<_> = fields.iter().map(|&field| (field, 0)).collect();
        while let Some((field, depth)) = stack.pop() {
            if depth > MAX_FIELD_DEPTH || budget == 0 { return false; }
            budget -= 1;
            match field {
                FieldType::Scalar(_) => {}
                FieldType::Array(element, _) => stack.push((element, depth + 1)),
                FieldType::Parameter(slot) => {
                    if *slot as usize >= *arity { return false; }
                    used |= 1 << slot;
                }
                FieldType::Tuple(items) => {
                    if items.len() > budget { return false; }
                    stack.extend(items.iter().map(|t| (t, depth + 1)));
                }
                FieldType::Record(owner, args) => {
                    let child = *owner as usize;
                    if records.get(child).is_none_or(|(n, _)| *n != args.len()) { return false; }
                    parents[child].push(id);
                    remaining[id] += 1;
                    stack.extend(args.iter().map(|t| (t, depth + 1)));
                }
            }
        }
        if used != (1 << arity) - 1 { return false; }
        if remaining[id] == 0 { pending.push(id); }
    }
    let mut visited = 0;
    while let Some(child) = pending.pop() {
        visited += 1;
        for &id in &parents[child] {
            remaining[id] -= 1;
            if remaining[id] == 0 { pending.push(id); }
        }
    }
    visited == records.len()
}

/// Declarations from one native-checked projection provider.
#[derive(Clone, Debug)]
pub struct ProjectionFamily {
    pub receiver: NamedDefinition,
    pub family: NamedDefinition,
    pub item: NamedDefinition,
    pub lifetime: String,
    pub lifetime_span: Span,
    pub implementation: Option<ProjectionImplementation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedDefinition {
    pub name: String,
    pub name_span: Span,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ProjectionImplementation {
    pub span: Span,
    pub item: NamedDefinition,
    pub lifetime: String,
    pub lifetime_span: Span,
    pub receiver_outlives: Option<Span>,
    pub referent: ProjectionReferent,
}

/// Pointees reconstructed from the checked associated assignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionReferent {
    Bool,
    Char,
    Integer(IntegerType),
    IntegerSlice(IntegerType),
    Str,
}

/// The exact language type of a checked function parameter or result.
/// A bool or char has its own one-byte TyKind tag, separate from an
/// integer with the same storage width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScalarType {
    Integer(IntegerType),
    Bool,
    Char,
}

impl ScalarType {
    pub fn from_rust_name(name: &str) -> Option<Self> {
        match name {
            "bool" => Some(Self::Bool),
            "char" => Some(Self::Char),
            _ => IntegerType::from_rust_name(name).map(Self::Integer),
        }
    }

    fn direct_c_integer(self) -> bool {
        use IntegerType::*;
        matches!(self, Self::Integer(Isize | Usize | I32 | U32 | I64 | U64))
    }

    fn has_direct_native_abi(self) -> bool {
        match self {
            Self::Integer(kind) => kind.has_direct_native_abi(),
            Self::Bool | Self::Char => true,
        }
    }

    fn metadata_tags(self) -> &'static [u8] {
        match self {
            Self::Integer(kind) => &IntegerType::TYPES[kind as usize].2,
            Self::Bool => &[0],
            Self::Char => &[1],
        }
    }
}

/// Primitive integer identities in the pinned Rust TyKind and IntTy/UintTy orders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum IntegerType { Isize, I8, I16, I32, I64, I128, Usize, U8, U16, U32, U64, U128 }

impl IntegerType {
    const TYPES: [(Self, &str, [u8; 2]); 12] = [
        (Self::Isize, "isize", [2, 0]),
        (Self::I8, "i8", [2, 1]),
        (Self::I16, "i16", [2, 2]),
        (Self::I32, "i32", [2, 3]),
        (Self::I64, "i64", [2, 4]),
        (Self::I128, "i128", [2, 5]),
        (Self::Usize, "usize", [3, 0]),
        (Self::U8, "u8", [3, 1]),
        (Self::U16, "u16", [3, 2]),
        (Self::U32, "u32", [3, 3]),
        (Self::U64, "u64", [3, 4]),
        (Self::U128, "u128", [3, 5]),
    ];

    fn has_direct_native_abi(self) -> bool {
        !matches!(self, Self::I128 | Self::U128)
    }

    pub fn from_rust_name(name: &str) -> Option<Self> {
        Self::TYPES.iter().find(|row| row.1 == name).map(|row| row.0)
    }

    pub fn rust_name(self) -> &'static str {
        Self::TYPES[self as usize].1
    }

    fn metadata_tags(self) -> [u8; 2] {
        Self::TYPES[self as usize].2
    }

    fn from_metadata_tags(tags: &[u8]) -> Option<Self> {
        Self::TYPES.iter().find(|row| row.2 == tags).map(|row| row.0)
    }
}

#[derive(Clone, Debug)]
pub struct DocComment {
    pub span: Span,
    pub text: String,
    pub block: bool,
}

/// The supported subset of the pinned MIR binary-operation discriminants.
/// No value depends on enum declaration order in this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScalarOp {
    Sub = 3, BitAnd = 12, BitOr = 13, Eq = 18, Lt = 19, Le = 20, Ne = 21, Ge = 22, Gt = 23,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScalarBody {
    Argument(usize),
    Expression(Vec<ScalarStep>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarStep {
    Literal(ScalarType, u64),
    Binary(ScalarOp, usize, usize),
    HalfU64(usize),
    CheckedSubU64(usize, usize, usize),
}

impl ScalarStep {
    fn result(self) -> ScalarType {
        match self {
            Self::Literal(ty, _) => ty,
            Self::HalfU64(_) | Self::CheckedSubU64(..) | Self::Binary(ScalarOp::Sub, ..) => ScalarType::Integer(IntegerType::U64),
            _ => ScalarType::Bool,
        }
    }
}

impl ScalarType {
    // Fixed by the x86_64 metadata contract, including pointer width.
    fn literal_bytes(self) -> usize {
        use IntegerType::*;
        match self {
            Self::Bool | Self::Integer(I8 | U8) => 1,
            Self::Integer(I16 | U16) => 2,
            Self::Char | Self::Integer(I32 | U32) => 4,
            Self::Integer(I64 | U64 | Usize | Isize) => 8,
            Self::Integer(I128 | U128) => 16,
        }
    }

    fn valid_bits(self, bits: u64) -> bool {
        match self {
            Self::Bool => bits <= 1,
            Self::Char => u32::try_from(bits).ok().and_then(char::from_u32).is_some(),
            Self::Integer(_) => self.literal_bytes() <= 8 && (bits as u128) < (1u128 << (8 * self.literal_bytes())),
        }
    }
}

impl ScalarBody {
    fn valid(&self, params: &[ScalarType], result: ScalarType) -> bool {
        if params.len() > 64 { return false; }
        match self {
            Self::Argument(slot) => params.get(*slot) == Some(&result),
            Self::Expression(ops) => {
                if ops.is_empty() || ops.len() > 128 { return false; }
                let mut types = params.to_vec();
                for &step in ops {
                    match step {
                        ScalarStep::Literal(ty, bits) => {
                            if !ty.valid_bits(bits) { return false; }
                        }
                        ScalarStep::CheckedSubU64(a, b, mut flag) => {
                            if types.get(a) != Some(&step.result()) || types.get(b) != Some(&step.result())
                                || types.get(flag) != Some(&ScalarType::Bool) { return false; }
                            // The overflow comparison must use this exact pair of
                            // operands. Inner ANDs mask it with the active path.
                            loop {
                                let Some(at) = flag.checked_sub(params.len()) else { return false; };
                                match ops.get(at) {
                                    Some(ScalarStep::Binary(ScalarOp::Lt, x, y)) if (*x, *y) == (a, b) => break,
                                    Some(ScalarStep::Binary(ScalarOp::BitAnd, prior, _)) if *prior < flag => flag = *prior,
                                    _ => return false,
                                }
                            }
                        }
                        ScalarStep::HalfU64(a) => {
                            if types.get(a) != Some(&step.result()) { return false; }
                        }
                        ScalarStep::Binary(op, a, b) => {
                            let Some(&ty) = types.get(a) else { return false; };
                            if types.get(b) != Some(&ty)
                                || matches!(op, ScalarOp::BitAnd | ScalarOp::BitOr | ScalarOp::Sub)
                                    && ty != step.result()
                            { return false; }
                        }
                    }
                    types.push(step.result());
                }
                types.last() == Some(&result)
            }
        }
    }
}


/// A completed ordinary, safe, nongeneric scalar declaration.
/// The native completion producer supplies the original documentation and
/// checks the remaining declaration and body obligations.
#[derive(Clone, Debug)]
pub struct Function {
    pub no_mangle: bool,
    pub extern_c: bool,
    /// Source module slot, distinct from the root and impl namespaces.
    pub module: Option<u32>,
    /// Nominal owner and enclosing impl span. Parameter zero carries the
    /// physical ABI of the single field, not the nominal signature type.
    pub receiver: Option<(String, Span)>,
    pub definition: NativeId,
    pub name: String,
    pub name_span: Span,
    pub span: Span,
    pub public: bool,
    pub docs: Vec<DocComment>,
    pub inline_never: bool,
    /// A checked scalar expression. Keep value and type spans
    /// separate for the assignment and the return-place declaration.
    pub const_body: Option<(ScalarBody, Span, Span)>,
    pub parameters: Vec<Parameter>,
    pub result: ScalarType,
    pub calls: Vec<NativeId>,
}

#[derive(Clone, Debug)]
pub struct EmittedFunction {
    pub definition: NativeId,
    pub symbol: String,
}

/// The profile represented by this first source-owned seam. These flags come
/// from the original request; this interface does not rewrite its optimization,
/// panic, debug, MIR-sharing or inlining settings to avoid an obligation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub overflow_checks: bool,
    pub debug_assertions: bool,
    pub panic_abort: bool,
}

/// An actual native producer object, its planned archive member name, and the
/// source definitions its symbol table owns. The digest precedes verified Rust
/// symbol renaming; the host separately binds final renamed member bytes.
#[derive(Clone, Debug)]
pub struct ObjectMember {
    pub member: String,
    pub producer_object_sha256: [u8; 32],
    pub definitions: Vec<NativeId>,
}

pub struct Module<'a> {
    pub public: bool,
    pub definition: NamedDefinition,
    pub path: &'a str,
    pub source: &'a str,
}

pub struct Input<'a> {
    pub modules: &'a [Module<'a>],
    pub crate_name: &'a str,
    pub metadata: &'a str,
    pub extra_filename: &'a str,
    /// Actual unstable -Z request; absent and explicit true remain distinct tracked facts.
    pub embed_metadata: Option<bool>,
    pub source_path: &'a str,
    pub working_directory: &'a str,
    pub source: &'a str,
    pub root_span: Span,
    pub profile: Profile,
    pub functions: &'a [Function],
    pub aliases: &'a [Alias],
    pub templates: &'a [Template],
    pub traits: &'a [Trait],
    pub records: &'a [Record],
    pub constants: &'a [Constant],
    pub reexports: &'a [Reexport],
    pub emitted: &'a [EmittedFunction],
    pub backend_helpers: &'a [String],
    /// Canonically ordered producer objects; definitions partition `emitted`.
    pub objects: &'a [ObjectMember],
}

#[derive(Clone, Debug)]
pub struct SymbolMapping {
    pub no_mangle: bool,
    pub definition: NativeId,
    pub rust_def_index: u32,
    pub rust_def_path_hash: u64,
    pub native_symbol: String,
    pub rust_symbol: String,
    pub public: bool,
}

pub struct Encoded {
    pub metadata: Vec<u8>,
    /// Split rlibs contain this header-only stub, bound to the full metadata SVH.
    pub metadata_stub: Option<Vec<u8>>,
    pub stable_crate_id: u64,
    pub crate_hash: [u8; 16],
    pub symbols: Vec<SymbolMapping>,
}

pub fn encode(input: &Input<'_>, sdk: &Sdk) -> Result<Encoded, String> {
    validate(input, sdk, true, None)?;
    encode::encode(input, sdk, true, None)
}

/// Encode metadata for a checked library. Checked definitions and signatures
/// remain visible, while the pinned Rust export providers return no symbols.
pub fn encode_check(input: &Input<'_>, sdk: &Sdk) -> Result<Vec<u8>, String> {
    validate(input, sdk, false, None)?;
    Ok(encode::encode(input, sdk, false, None)?.metadata)
}

pub fn encode_projection_check(input: &Input<'_>, sdk: &Sdk, family: &ProjectionFamily) -> Result<Vec<u8>, String> {
    validate(input, sdk, false, Some(family))?;
    Ok(encode::encode(input, sdk, false, Some(family))?.metadata)
}

pub fn encode_projection_archive(input: &Input<'_>, sdk: &Sdk, family: &ProjectionFamily) -> Result<Encoded, String> {
    validate(input, sdk, true, Some(family))?;
    encode::encode(input, sdk, true, Some(family))
}

/// Original `RmetaLink::encode` for the actual Rust object members of the
/// admitted library. The completed scope has no foreign native libraries;
/// an empty member list cannot stand in for the emitted object inventory.
pub fn encode_rlib_link(object_members: &[&str]) -> Result<Vec<u8>, String> {
    let mut seen = BTreeSet::new();
    if object_members.is_empty() || object_members.len() > 65_535 {
        return Err("rlib link metadata requires the actual nonempty object member inventory".into());
    }
    for name in object_members {
        if name.is_empty() || name.len() > 255 || !name.ends_with(".o")
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || !seen.insert(*name)
        {
            return Err("rlib object member name is malformed or duplicated".into());
        }
    }
    Ok(encode_link_inventory(object_members))
}

/// The checked provider consists entirely of type declarations. Its original
/// link inventory has no function bodies, object members or native libraries.
pub fn encode_projection_link() -> Vec<u8> {
    encode_link_inventory(&[])
}

fn encode_link_inventory(object_members: &[&str]) -> Vec<u8> {
    use upstream::codec::Encoder;
    let mut encoder = upstream::mem_encoder::MemEncoder::new();
    encoder.emit_usize(object_members.len());
    for name in object_members { encoder.emit_str(name); }
    encoder.emit_usize(0); // Native libraries are absent in the completed scope.
    let mut bytes = encoder.finish();
    bytes.extend_from_slice(b"rust-end-file");
    bytes
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().enumerate().all(|(i, c)| {
            c == b'_' || c.is_ascii_alphabetic() || (i != 0 && c.is_ascii_digit())
        })
}

fn validate(input: &Input<'_>, sdk: &Sdk, link: bool, projection: Option<&ProjectionFamily>) -> Result<(), String> {
    let failure = |reason: &str| format!("native metadata completion: {reason}");
    if !identifier(input.crate_name)
        || input.metadata.len() > 128
        || !input.metadata.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(failure("invalid original crate identity"));
    }
    if input.extra_filename.len() > 128
        || !(input.extra_filename.is_empty() || input.extra_filename.starts_with('-'))
        || !input.extra_filename.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)) {
        return Err(failure("invalid original extra-filename"));
    }
    if !input.source_path.starts_with('/') || input.source_path.contains('\0')
        || !input.working_directory.starts_with('/') || input.working_directory.contains('\0')
    {
        return Err(failure("absolute Unicode source path is required"));
    }
    if input.source.len() > 2 * 1024 * 1024
        || input.source.as_bytes().iter().enumerate().any(|(at, &byte)| {
            byte == b'\r' && input.source.as_bytes().get(at + 1) != Some(&b'\n')
        })
        || input.root_span != (Span { file: 0, lo: 0, hi: input.source.len() as u32 })
    {
        return Err(failure("source normalization/span context is unrepresented"));
    }
    let source = |file: u32| if file == 0 { Some(input.source) }
        else { input.modules.get(file as usize - 1).map(|m| m.source) };
    let named_in = |item: &NamedDefinition, file| {
        let Some(text) = source(file) else { return false; };
        identifier(&item.name) && item.span.file == file && item.name_span.file == file
            && item.span.lo <= item.name_span.lo
            && item.name_span.hi <= item.span.hi
            && text.get(item.span.lo as usize..item.span.hi as usize).is_some()
            && text.get(item.name_span.lo as usize..item.name_span.hi as usize) == Some(item.name.as_str())
    };
    let named = |item: &NamedDefinition| named_in(item, 0);
    let mut record_names = BTreeSet::new();
    if !input.modules.is_empty() {
        let mut paths = BTreeSet::from([input.source_path]);
        if projection.is_some() ||
            input.modules.iter().any(|module| !named(&module.definition)
                || !record_names.insert((0, &module.definition.name))
                || !module.path.starts_with('/') || module.path.contains('\0') || !paths.insert(module.path)
                || module.source.len() > 2 * 1024 * 1024 || !module.source.is_ascii()
                || module.source.as_bytes().iter().enumerate().any(|(i, &c)|
                    c == b'\r' && module.source.as_bytes().get(i + 1) != Some(&b'\n'))) {
            return Err(failure("invalid file module identity or source"));
        }
    }
    if let Some(family) = projection {
        let lifetime = |name: &str, span: Span| span.file == 0 && name.strip_prefix('\'').is_some_and(identifier)
            && input.source.get(span.lo as usize..span.hi as usize) == Some(name);
        if !input.aliases.is_empty() || !input.templates.is_empty() || !input.records.is_empty() || sdk.standard || sdk.dependencies.len() != 2 || sdk.core_size_traits.is_none()
            || family.receiver.name == family.family.name
            || ![&family.receiver, &family.family, &family.item].into_iter().all(named)
            || !lifetime(&family.lifetime, family.lifetime_span)
            || family.implementation.as_ref().is_some_and(|implementation| {
                if implementation.span.file != 0 || implementation.receiver_outlives.is_some_and(|s| s.file != 0) { return true; }
                !named(&implementation.item) || implementation.item.name != family.item.name
                    || !lifetime(&implementation.lifetime, implementation.lifetime_span)
                    || implementation.receiver_outlives.is_some_and(|span| {
                        !lifetime(&implementation.lifetime, span)
                            || span.lo < implementation.item.span.lo || span.hi > implementation.item.span.hi
                    })
                    || input.source.get(implementation.span.lo as usize..implementation.span.hi as usize).is_none()
            })
        {
            return Err(failure("unrepresented projection declaration inventory"));
        }
    }
    if !valid_fields(&input.records.iter().map(|record| (
        record.parameters.len(), record.fields.iter().chain(record.variants.iter().flatten().flat_map(|v| &v.fields)).map(|field| &field.ty).collect(),
    )).collect::<Vec<_>>()) {
        return Err(failure("unresolved, recursive or ill-formed record field types"));
    }
    let check_docs = |docs: &[DocComment], mut doc_end: u32, limit: u32, file: u32| {
        let text = |span: Span| {
            (span.file == file).then_some(())?;
            source(file)?.get(span.lo as usize..span.hi as usize)
        };
        for doc in docs {
            let spelled = text(doc.span).and_then(|written| {
                if doc.block {
                    written.strip_prefix("/**")?.strip_suffix("*/")
                } else {
                    written.strip_prefix("///")
                }
            });
            let spelling_matches = spelled.is_some_and(|spelling| {
                if spelling.contains("\r\n") {
                    spelling.replace("\r\n", "\n") == doc.text
                } else {
                    spelling == doc.text
                }
            });
            if doc.span.lo < doc_end || doc.span.hi > limit || !spelling_matches {
                return Err(failure("documentation differs from completed source"));
            }
            doc_end = doc.span.hi;
        }
        Ok(())
    };
    let mut ends = BTreeMap::new();
    let mut count = input.modules.len().saturating_add(input.functions.len()).saturating_add(input.constants.len()).saturating_add(input.reexports.len());
    for record in input.records {
        if record.variants.is_some() && record.layout != RecordLayout::Rust
            || record.layout == RecordLayout::CUnion && (record.constructor.is_some()
                || record.fields.is_empty() || !record.parameters.is_empty()) {
            return Err(failure("inconsistent record representation"));
        }
        count = count.saturating_add(record.width());
        let item = &record.definition;
        let file = item.span.file;
        let end = ends.entry(file).or_insert(0);
        if !named_in(item, file) || !record_names.insert((file, &item.name)) || item.span.lo < *end {
            return Err(failure("struct identity, span or order differs from completed source"));
        }
        check_docs(&record.docs, *end, item.name_span.lo, file)?;
        if let Some(mark) = record.must_use {
            let spelling = source(file).and_then(|s| s.get(mark.lo as usize..mark.hi as usize));
            if mark.file != file || mark.lo < *end || mark.hi > item.name_span.lo
                || spelling.is_none_or(|s| !s.starts_with('#') || !s.ends_with("must_use"))
                || record.docs.iter().any(|doc| doc.span.lo < mark.hi && doc.span.hi > mark.lo) {
                return Err(failure("must_use differs from completed source"));
            }
        }
        let mut field_names = BTreeSet::new();
        let mut previous = item.name_span.hi;
        let mut param_names = BTreeSet::new();
        if record.constructor.is_some() && (record.variants.is_some()
            || record.constructor == Some(StructCtor::Unit) && !record.fields.is_empty()
            || record.fields.len() > u16::MAX as usize) {
            return Err(failure("invalid struct constructor shape"));
        }
        if !record.parameters.is_empty() && (sdk.core_ordinal().is_none() || sdk.core_size_traits.is_none() || record.parameters.len() > 16) {
            return Err(failure("unrepresented generic record context"));
        }
        for param in &record.parameters {
            if !named_in(param, file) || !param_names.insert(&param.name) || param.span.lo < previous || param.span.hi > item.span.hi
            {
                return Err(failure("unused or invalid record type parameter"));
            }
            previous = param.span.hi;
        }
        if let Some(variants) = &record.variants {
            if !record.fields.is_empty() {
                return Err(failure("invalid enum declaration"));
            }
            for v in variants {
                let variant = &v.definition;
                check_docs(&v.docs, previous, variant.name_span.lo, file)?;
                if !named_in(variant, file) || !field_names.insert(&variant.name)
                    || variant.span.lo < previous || variant.span.hi > item.span.hi {
                    return Err(failure("variant identity, span or order differs from its enum"));
                }
                if v.constructor == Some(StructCtor::Unit) && !v.fields.is_empty()
                    || v.fields.len() > u16::MAX as usize {
                    return Err(failure("invalid enum constructor shape"));
                }
                let mut keys = BTreeSet::new();
                let mut after = variant.name_span.hi;
                for (i, f) in v.fields.iter().enumerate() {
                    let d = &f.definition;
                    check_docs(&f.docs, after, d.name_span.lo, file)?;
                    let valid = if v.constructor == Some(StructCtor::Tuple) {
                        d.name == format!("{i}") && d.span.file == file && d.name_span.file == file
                            && d.span.lo == d.name_span.lo && d.span.lo < d.name_span.hi && d.name_span.hi <= d.span.hi
                    } else { named_in(d, file) };
                    if !valid || !f.public || !keys.insert(&d.name) || d.span.lo < after || d.span.hi > variant.span.hi {
                        return Err(failure("enum field identity, visibility or order changed"));
                    }
                    after = d.span.hi;
                }
                previous = variant.span.hi;
            }
        }
        for (index, field) in record.fields.iter().enumerate() {
            check_docs(&field.docs, previous, field.definition.name_span.lo, file)?;
            let field = &field.definition;
            let valid = if record.constructor == Some(StructCtor::Tuple) {
                field.name == format!("{index}") && field.span.file == file && field.name_span.file == file
                    && field.span.lo == field.name_span.lo && field.span.lo < field.name_span.hi
                    && field.name_span.hi <= field.span.hi
                    && source(file).and_then(|s| s.get(field.span.lo as usize..field.span.hi as usize)).is_some()
            } else { named_in(field, file) };
            if !valid || !field_names.insert(&field.name)
                || field.span.lo < previous || field.span.hi > item.span.hi
            {
                return Err(failure("field identity, span or order differs from its struct"));
            }
            previous = field.span.hi;
        }
        *end = item.span.hi;
    }
    let mut trait_impls = BTreeMap::new();
    for t in input.traits {
        let item = &t.definition;
        if projection.is_some() || !named(item) || !record_names.insert((0, &item.name)) {
            return Err(failure("invalid or duplicate trait identity"));
        }
        let mut method_names = BTreeSet::new();
        for method in &t.methods {
            let d = &method.definition;
            let r = method.receiver;
            if !named(d) || d.span.lo < item.span.lo || d.span.hi > item.span.hi
                || r.file != 0 || r.lo < d.name_span.hi || r.hi > d.span.hi
                || input.source.get(r.lo as usize..r.hi as usize) != Some("self")
                || !method_names.insert(&d.name) {
                return Err(failure("invalid associated function in trait"));
            }
        }
        let mut owners = BTreeSet::new();
        for &(subject, span) in &t.implementations {
            let valid = match subject {
                TraitSubject::Record(slot) => input.records.get(slot as usize).is_some_and(|r|
                    r.parameters.is_empty() && r.variants.is_none() && r.definition.span.file == 0),
                TraitSubject::Scalar(_) => true,
            };
            if !valid || !owners.insert(subject) || trait_impls.insert(span, (t, subject, BTreeSet::new())).is_some()
                || span.file != 0 || span.lo >= span.hi || span.hi as usize > input.source.len() {
                return Err(failure("invalid or duplicate trait implementation"));
            }
        }
        count = count.saturating_add(1 + t.implementations.len() + t.methods.len());
    }
    count = count.saturating_add(input.aliases.len());
    for alias in input.aliases {
        let item = &alias.definition;
        if !named(item) || !record_names.insert((0, &item.name)) {
            return Err(failure("invalid type alias or duplicate type binding"));
        }
        check_docs(&alias.docs, 0, item.name_span.lo, 0)?;
    }
    for t in input.templates {
        if t.inherited > t.parameters.len() || t.inherited > 0 && t.implementation.is_none() {
            return Err(failure("invalid inherited generic parameter count"));
        }
        count = count.saturating_add(1 + t.parameters.len() - t.inherited);
    }
    if count > 65_535 || count == 0 && projection.is_none() {
        return Err(failure("a bounded completed declaration inventory is required"));
    }
    let mut definitions = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut module_names = BTreeSet::new();
    let mut template_ids = BTreeSet::new();
    let mut inherent_spans = BTreeSet::new();
    if !input.templates.is_empty() {
        let shapes = input.records.iter().map(|r| (r.parameters.len(), (r.variants.is_none() && r.layout != RecordLayout::CUnion).then(||
            r.fields.iter().map(|f| &f.ty).collect()))).collect::<Vec<_>>();
        for t in input.templates {
            let d = &t.definition;
            let mut params = BTreeSet::new();
            let mut args = BTreeSet::new();
            let mut end = d.name_span.hi;
            let file = d.span.file;
            let text = source(file).ok_or_else(|| failure("missing template source"))?;
            let owner = t.implementation.as_ref().map(|(name, _)| name);
            if let Some((name, span)) = &t.implementation {
                if file != span.file || span.lo > d.span.lo || span.hi < d.span.hi
                    || text.get(span.lo as usize..span.hi as usize).is_none()
                    || !input.records.iter().any(|r| r.definition.span.file == file && r.definition.name == *name
                        && r.parameters.len() == t.inherited && r.variants.is_none()) {
                    return Err(failure("associated template lacks a matching inherent impl"));
                }
                if inherent_spans.insert(*span) {
                    count += 1 + t.inherited;
                    if count > 65_535 { return Err(failure("too many inherent implementation definitions")); }
                }
            }
            let fresh = if file == 0 { names.insert((owner, &d.name)) } else { module_names.insert((file, owner, &d.name)) };
            check_docs(&t.docs, 0, d.name_span.lo, file)?;
            if !named_in(d, file) || sdk.core_size_traits.is_none() || sdk.core_ordinal().is_none()
                || !fresh || !template_ids.insert(t.id)
                || t.projected && (owner.is_none() || t.inputs.first().is_none_or(|p| p.0 != "self"))
                || !valid_transfer(t.projected, t.parameters.len(), &t.inputs.iter().map(|arg| &arg.2).collect::<Vec<_>>(),
                    &t.output, &t.moves, &shapes) {
                return Err(failure("invalid checked template identity, signature or move sequence"));
            }
            if let Some((_, span)) = t.implementation.as_ref() {
                let mut previous = span.lo;
                for param in &t.parameters[..t.inherited] {
                    if !named_in(param, file) || param.span.lo < previous || param.span.hi > d.name_span.lo
                        || !params.insert(&param.name) {
                        return Err(failure("invalid inherited type parameter"));
                    }
                    previous = param.span.hi;
                }
            }
            for param in &t.parameters[t.inherited..] {
                if !named_in(param, file) || param.span.lo < end || !params.insert(&param.name) {
                    return Err(failure("invalid template parameter"));
                }
                end = param.span.hi;
            }
            for (i, (name, span, ty)) in t.inputs.iter().enumerate() {
                if name == "self" && !(i == 0 && matches!(ty, FieldType::Record(slot, vars)
                    if vars.iter().cloned().eq((0..t.inherited as u32).map(FieldType::Parameter))
                    && input.records.get(*slot as usize).is_some_and(|r| owner == Some(&r.definition.name)
                        && r.definition.span.file == file))) {
                    return Err(failure("template receiver differs from its declared owner"));
                }
                if span.file != file || span.lo < end || !args.insert(name) ||
                    text.get(span.lo as usize..span.hi as usize) != Some(name) {
                    return Err(failure("invalid template argument"));
                }
                end = span.hi;
            }
            if t.result_span.file != file || t.result_span.lo < end || t.result_span.lo >= t.result_span.hi
                || t.result_span.hi >= d.span.hi {
                return Err(failure("invalid template result interval"));
            }
        }
    }
    let mut previous = 0;
    for export in input.reexports {
        let item = &export.definition;
        let fresh = match export.target {
            ExportTarget::Record(_) | ExportTarget::Alias(_) => record_names.insert((0, &item.name)),
            ExportTarget::ImportedItem(id) => match sdk.dependency_items.get(&id) {
                Some((PublicKind::Record | PublicKind::Enum | PublicKind::Alias, _, _)) => record_names.insert((0, &item.name)),
                Some(_) => names.insert((None, &item.name)),
                None => return Err(failure("reexport is absent from the dependency context")),
            },
            _ => names.insert((None, &item.name)),
        };
        if projection.is_some() || !named(item) || !fresh || item.span.lo < previous {
            return Err(failure("invalid public reexport identity or use site"));
        }
        previous = item.span.hi;
    }
    let mut previous = BTreeMap::new();
    for c in input.constants {
        let item = &c.definition;
        let file = item.span.file;
        let end = previous.entry(file).or_insert(0);
        let fresh = if file == 0 { names.insert((None, &item.name)) } else { module_names.insert((file, None, &item.name)) };
        if projection.is_some() || !named_in(item, file) || c.value_span.file != file || c.type_span.file != file || !fresh
            || item.span.lo < *end || match &c.bits {
                ConstantBits::Scalar(x) => !c.ty.valid_bits(*x),
                ConstantBits::Array(xs) => xs.len() > field_type::MAX_CONSTANT_ELEMENTS
                    || xs.iter().any(|&x| !c.ty.valid_bits(x)),
            }
            || c.type_span.lo <= item.name_span.hi || c.type_span.lo >= c.type_span.hi
            || c.value_span.lo < c.type_span.hi || c.value_span.lo >= c.value_span.hi
            || c.value_span.hi > item.span.hi
        { return Err(failure("constant type, value or span differs from checked declaration")); }
        check_docs(&c.docs, *end, item.name_span.lo, file)?;
        *end = item.span.hi;
    }
    let mut implementation: Option<(&String, &Span)> = None;
    let mut last_span_end = 0;
    let mut last_file = 0;
    for function in input.functions {
        let file = function.span.file;
        if template_ids.contains(&function.definition) || file < last_file || file.checked_sub(1) != function.module {
            return Err(failure("wrong function module or source order"));
        }
        if file != last_file { last_span_end = 0; last_file = file; implementation = None; }
        let text = |span: Span| {
            (span.file == file).then_some(())?;
            source(file)?.get(span.lo as usize..span.hi as usize)
        };
        if function.no_mangle && (!function.public || function.receiver.is_some() || function.module.is_some()
            || function.const_body.is_some()) { return Err(failure("invalid unmangled export")); }
        if function.extern_c && (function.const_body.is_some() || function.receiver.is_some()
            || !function.result.direct_c_integer()
            || function.parameters.iter().any(|p| !matches!(p.ty, InputType::Value(k) if k.direct_c_integer()))) {
            return Err(failure("unrepresented foreign calling convention"));
        }
        if let Some((program, value, result)) = &function.const_body {
            let params = function.parameters.iter().map(|p| p.ty.scalar()).collect::<Option<Vec<_>>>()
                .ok_or_else(|| failure("callback in scalar CTFE body"))?;
            if function.parameters.iter().any(|p| p.ty.borrowed()) {
                return Err(failure("borrowed parameter in scalar CTFE body"));
            }
            if value.file != file || result.file != file || function.receiver.is_some() || !function.calls.is_empty()
                || !program.valid(&params, function.result)
                || matches!(program, ScalarBody::Argument(slot)
                    if text(*value) != Some(function.parameters[*slot].name.as_str()))
                || result.lo <= function.name_span.hi || result.lo >= result.hi || result.hi > value.lo
                || text(*result).is_none() || value.lo >= value.hi || text(*value).is_none() || value.hi >= function.span.hi
            {
                return Err(failure("constant expression differs from its signature or source"));
            }
        }
        let trait_item = if let Some((owner, span)) = &function.receiver
            && let Some((t, subject, seen)) = trait_impls.get_mut(span) {
            let method = t.methods.iter().find(|m| m.definition.name == function.name)
                .ok_or_else(|| failure("impl method absent from checked trait"))?;
            let scalar = match *subject {
                TraitSubject::Record(slot) => {
                    let record = &input.records[slot as usize];
                    let [field] = record.fields.as_slice() else { return Err(failure("unsupported method receiver layout")); };
                    let FieldType::Scalar(kind) = field.ty else { return Err(failure("non-scalar receiver field")); };
                    if &record.definition.name != owner { return Err(failure("impl record changed")); }
                    kind
                }
                TraitSubject::Scalar(kind) if ScalarType::from_rust_name(owner) == Some(kind) => kind,
                _ => return Err(failure("impl receiver changed")),
            };
            if !function.public || !seen.insert(&function.name) || method.result != function.result
                || span.lo > function.span.lo || span.hi < function.span.hi || text(*span).is_none()
                || !matches!(function.parameters.as_slice(), [param] if param.name == "self" && param.ty == method.input.map(|_| scalar))
            { return Err(failure("trait implementation signature or identity changed")); }
            true
        } else { false };
        if !trait_item && let Some((owner, span)) = &function.receiver {
            let Some(record) = input.records.iter().find(|r| r.definition.span.file == file && r.definition.name == *owner) else {
                return Err(failure("inherent method has no nominal owner"));
            };
            if !function.public || record.fields.len() != 1
                || function.parameters.first().is_none_or(|p| p.name != "self" || p.ty.scalar().map(FieldType::Scalar).as_ref() != Some(&record.fields[0].ty))
                || span.lo > function.span.lo || span.hi < function.span.hi || text(*span).is_none()
                || implementation.is_some_and(|prev| prev != (owner, span) && prev.1.hi > span.lo)
            {
                return Err(failure("method receiver or enclosing impl differs from completed declaration"));
            }
            implementation = Some((owner, span));
            if inherent_spans.insert(*span) {
                count += 1;
                if count > 65_535 { return Err(failure("too many inherent implementation definitions")); }
            }
        }
        if !identifier(&function.name)
            || !trait_item && !(if file == 0 { names.insert((function.receiver.as_ref().map(|r| &r.0), &function.name)) }
                else { module_names.insert((file, function.receiver.as_ref().map(|r| &r.0), &function.name)) })
            || definitions.insert(function.definition, function).is_some()
            || function.span.lo < last_span_end
            || function.span.lo >= function.span.hi
            || text(function.span).is_none()
            || function.name_span.lo < function.span.lo
            || function.name_span.hi > function.span.hi
            || text(function.name_span) != Some(function.name.as_str())
            || function.parameters.len() > 254
        {
            return Err(failure("definition identity, order, name or span differs from completed source"));
        }
        check_docs(&function.docs, last_span_end, function.name_span.lo, file)?;
        last_span_end = function.span.hi;
        if link && !function.result.has_direct_native_abi() {
            return Err(failure("unrepresented linked integer result ABI"));
        }
        let mut parameters = BTreeSet::new();
        for parameter in &function.parameters {
            if let InputType::Function { inputs, output, .. } = &parameter.ty
                && (function.receiver.is_some() || inputs.len() > 64 || !output.direct_c_integer()
                    || inputs.iter().any(|s| !s.direct_c_integer())) {
                return Err(failure("callback requires a direct integer ABI"));
            }
            if link && parameter.ty.scalar().is_some_and(|s| !s.has_direct_native_abi()) {
                return Err(failure("unrepresented linked integer parameter ABI"));
            }
            if !identifier(&parameter.name)
                || !parameters.insert(&parameter.name)
                || parameter.span.lo < function.name_span.hi
                || parameter.span.hi > function.span.hi
                || text(parameter.span) != Some(parameter.name.as_str())
            {
                return Err(failure("parameter identity/span differs from completed source"));
            }
        }
    }
    if trait_impls.values().any(|(t, _, seen)| t.methods.len() != seen.len()) {
        return Err(failure("incomplete trait implementation"));
    }
    if link && !input.functions.is_empty() {
        validate_emission(input, &definitions)?;
    } else if (!link && input.embed_metadata.is_some()) || !input.emitted.is_empty()
        || !input.objects.is_empty() || !input.backend_helpers.is_empty()
    {
        return Err(failure("metadata-only check has link or embedding inputs"));
    }
    // The call graph in both modes comes from the same checked generation.
    for function in input.functions {
        let mut calls = BTreeSet::new();
        for called in &function.calls {
            if (!definitions.contains_key(called) && !matches!(sdk.dependency_items.get(called), Some((PublicKind::Function, _, _)))) || !calls.insert(called) {
                return Err(failure("call edge is foreign or duplicated"));
            }
        }
    }
    Ok(())
}

fn validate_emission(input: &Input<'_>, definitions: &BTreeMap<NativeId, &Function>) -> Result<(), String> {
    let failure = |reason: &str| format!("native metadata completion: {reason}");
    let mut emitted = BTreeSet::new();
    let mut symbols = BTreeSet::new();
    for instance in input.emitted {
        if !definitions.contains_key(&instance.definition)
            || !emitted.insert(instance.definition)
            || !identifier(&instance.symbol)
            || !symbols.insert(&instance.symbol)
        {
            return Err(failure("emitted instance is missing, duplicated, foreign or malformed"));
        }
    }
    if emitted.len() != definitions.len() {
        return Err(failure("an accepted definition has no actual emitted instance"));
    }
    let member_names: Vec<_> = input.objects.iter().map(|object| object.member.as_str()).collect();
    encode_rlib_link(&member_names)?;
    let mut object_definitions = BTreeSet::new();
    let mut previous = None;
    for object in input.objects {
        if object.definitions.is_empty() || object.definitions.windows(2).any(|pair|pair[0]>=pair[1])
            || previous.is_some_and(|name: &str| name>=object.member.as_str()) {
            return Err(failure("object member/definition inventory is not canonical"));
        }
        previous=Some(object.member.as_str());
        for definition in &object.definitions {
            if !emitted.contains(definition) || !object_definitions.insert(*definition) {
                return Err(failure("object definition is duplicated or has no emitted instance"));
            }
        }
    }
    if object_definitions!=emitted { return Err(failure("emitted instance has no exact object owner")); }
    for helper in input.backend_helpers {
        if !identifier(helper) || !symbols.insert(helper) {
            return Err(failure("backend helper overlaps a source definition"));
        }
    }
    Ok(())
}


#[cfg(test)]
mod field_graph_tests {
    use super::{FieldType::*, ScalarType, MAX_FIELD_NODES, valid_fields};

    #[test]
    fn checked_transfers_respect_substitution_arity_and_linearity() {
        use super::valid_transfer;
        let t = Parameter(0);
        let u = Parameter(1);
        let pair = Record(0, vec![u.clone(), t.clone()]);
        let nested = Tuple(vec![t.clone()]);
        let wrapped = Tuple(vec![u.clone()]);
        let shapes = [(2, Some(vec![&nested, &u])), (2, None)];
        let check = |order: &[u32]| valid_transfer(false, 2, &[&t, &wrapped], &pair, order, &shapes);
        assert!(check(&[1, 0]));
        for order in [&[0, 1][..], &[0, 0], &[1, 1], &[1, 2], &[1], &[1, 0, 0]] {
            assert!(!check(order));
        }
        let homogeneous = [(1, Some(vec![&t, &t]))];
        let same = Record(0, vec![t.clone()]);
        assert!(valid_transfer(false, 1, &[&t, &t], &same, &[0, 1], &homogeneous));
        assert!(!valid_transfer(false, 1, &[&t, &t], &same, &[0, 0], &homogeneous));
        assert!(!valid_transfer(false, 1, &[&t, &t], &pair, &[0, 1], &shapes));
        assert!(!valid_transfer(false, 2, &[&t, &wrapped], &Record(1, vec![u.clone(), t.clone()]), &[1, 0], &shapes));
        assert!(valid_transfer(false, 1, &[&t], &t, &[0], &[]));
        assert!(!valid_transfer(false, 1, &[&t], &t, &[1], &[]));
    }

    #[test]
    fn projected_transfers_require_the_entire_instantiated_record() {
        use super::valid_transfer;
        use super::FieldType::*;
        let a = Parameter(0);
        let b = Parameter(1);
        let pair = Record(0, vec![b.clone(), a.clone()]);
        let result = Tuple(vec![a.clone(), b.clone()]);
        let fields = [(2, Some(vec![&a, &b]))];
        let check = |slots: &[u32]| valid_transfer(true, 2, &[&pair], &result, slots, &fields);
        assert!(check(&[1, 0]));
        for slots in [&[0, 1][..], &[1, 1], &[0], &[1, 2], &[]] { assert!(!check(slots)); }
        assert!(!valid_transfer(true, 2, &[&pair], &a, &[1], &fields));
        assert!(!valid_transfer(true, 2, &[&pair], &result, &[1, 0], &[(2, None)]));
        assert!(!valid_transfer(true, 2, &[&pair, &pair], &result, &[1, 0], &fields));
        let wrapper = Record(0, vec![result.clone()]);
        assert!(valid_transfer(true, 2, &[&wrapper], &result, &[0], &[(1, Some(vec![&a]))]));
    }

    #[test]
    fn structural_transfers_bind_every_destination_to_its_checked_input() {
        use super::valid_transfer;
        let t = Parameter(0);
        let u = Parameter(1);
        let tuple = Tuple(vec![u.clone(), t.clone()]);
        assert!(valid_transfer(false, 2, &[&t, &u], &tuple, &[1, 0], &[]));
        assert!(!valid_transfer(false, 2, &[&t, &u], &tuple, &[0, 1], &[]));
        assert!(!valid_transfer(false, 2, &[&t, &u], &tuple, &[0, 0], &[]));
        let array = |n| Array(alloc::boxed::Box::new(t.clone()), n);
        assert!(valid_transfer(false, 1, &[&t, &t], &array(2), &[1, 0], &[]));
        assert!(!valid_transfer(false, 2, &[&t, &u], &array(2), &[1, 0], &[]));
        assert!(!valid_transfer(false, 1, &[&t, &t], &array(2), &[1, 1], &[]));
        for n in [0, 1, 3, u64::MAX] {
            assert!(!valid_transfer(false, 1, &[&t, &t], &array(n), &[0, 1], &[]));
        }
    }

    #[test]
    fn forward_uses_and_substitution_are_checked_per_owner() {
        let field = Record(2, vec![Record(1, vec![Parameter(0)]), Parameter(0)]);
        let t = Parameter(0);
        let u = Parameter(1);
        assert!(valid_fields(&[(1, vec![&field]), (1, vec![&t]), (2, vec![&t, &u])]));
        assert!(!valid_fields(&[(1, vec![&field]), (1, vec![&t])]));
        assert!(!valid_fields(&[(1, vec![&field]), (1, vec![&t]), (1, vec![&t])]));
        assert!(!valid_fields(&[(1, vec![&field]), (1, vec![&u]), (2, vec![&t, &u])]));
        assert!(!valid_fields(&[(1, vec![&field]), (1, vec![&t]), (2, vec![&t, &t])]));
    }

    #[test]
    fn by_value_cycles_include_type_arguments() {
        use alloc::boxed::Box;
        let a = Record(0, vec![]);
        assert!(!valid_fields(&[(0, vec![&Array(Box::new(a.clone()), 0)])]));
        assert!(!valid_fields(&[(1, vec![&Array(Box::new(Parameter(1)), 2)])]));
        assert!(valid_fields(&[(1, vec![&Array(Box::new(Parameter(0)), u64::MAX)])]));
        let b = Record(1, vec![]);
        let wrapped = Record(2, vec![a.clone()]);
        assert!(!valid_fields(&[(0, vec![&a])]));
        assert!(!valid_fields(&[(0, vec![&b]), (0, vec![&a])]));
        assert!(!valid_fields(&[(0, vec![&b]), (0, vec![&wrapped]), (1, vec![&Parameter(0)])]));
        assert!(!valid_fields(&[(0, vec![&Tuple(vec![a])])]));
        let leaf = Scalar(ScalarType::Bool);
        assert!(!valid_fields(&[(0, vec![&leaf; MAX_FIELD_NODES]), (0, vec![&leaf])]));
    }
}

#[cfg(test)]
mod scalar_ctfe_tests {
    use super::{IntegerType, ScalarBody::*, ScalarOp::*, ScalarStep::*, ScalarType::*};

    #[test]
    fn checked_register_types_and_statement_order_are_required() {
        let word = Integer(IntegerType::U64);
        let params = [word, word, Bool];
        let valid = Expression(vec![HalfU64(0), Binary(Sub, 0, 3), Binary(Le, 1, 4), Binary(BitAnd, 5, 2)]);
        assert!(valid.valid(&params, Bool));
        assert!(!valid.valid(&params, word));
        assert!(!Argument(2).valid(&params, word));
        for bad in [
            Literal(Bool, 2), Literal(Char, 0xd800), Literal(Integer(IntegerType::I8), 256),
            Literal(Integer(IntegerType::U128), 1), HalfU64(2), Binary(BitAnd, 0, 1), Binary(Sub, 2, 2),
            Binary(Le, 0, 2), Binary(Eq, 3, 3), Binary(Ne, usize::MAX, 0),
        ] {
            assert!(!Expression(vec![bad]).valid(&params, bad.result()));
        }
    }

    #[test]
    fn checked_debit_requires_a_preceding_comparison_of_its_own_operands() {
        let word = Integer(IntegerType::U64);
        let params = [word, word, Bool];
        let lt = Binary(Lt, 0, 1);
        assert!(Expression(vec![lt, CheckedSubU64(0, 1, 3)]).valid(&params, word));
        assert!(Expression(vec![lt, Binary(BitAnd, 3, 2), CheckedSubU64(0, 1, 4)]).valid(&params, word));
        for invalid in [
            CheckedSubU64(1, 0, 3), CheckedSubU64(0, 1, 2), CheckedSubU64(0, 1, 4),
            CheckedSubU64(0, 1, usize::MAX), CheckedSubU64(2, 1, 3),
        ] {
            assert!(!Expression(vec![lt, invalid]).valid(&params, word));
        }
    }

    #[test]
    fn scalar_body_bounds_apply_before_serialization() {
        let step = Binary(Eq, 0, 0);
        assert!(Expression(vec![step; 128]).valid(&[Bool; 64], Bool));
        assert!(!Expression(vec![step; 129]).valid(&[Bool; 64], Bool));
        assert!(!Argument(0).valid(&[Bool; 65], Bool));
        assert!(!Expression(vec![]).valid(&[Bool], Bool));
    }
}
