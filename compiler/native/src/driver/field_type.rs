//! Checked, by-value field types shared by the native declaration and
//! metadata layers. Each supplies its own scalar identities. Record slots
//! always refer to the defining crate, never to a session-local AdtId.
extern crate alloc;
use self::alloc::{boxed::Box, vec::Vec};

/// The binder of a borrowed argument is local to one signature. Each
/// elided Rust input lifetime is a distinct universal in parameter order.
/// An explicit, shared or escaping lifetime needs additional region facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputType<T> {
    Value(T),
    Borrow { referent: T, mutable: bool },
    /// Safe, non-variadic function pointer with no bound regions.
    Function { extern_c: bool, inputs: Box<[T]>, output: T },
}

impl<T: Copy> InputType<T> {
    pub fn borrowed(&self) -> bool { matches!(self, Self::Borrow { .. }) }
    pub fn scalar(&self) -> Option<T> {
        match *self { Self::Value(t) | Self::Borrow { referent: t, .. } => Some(t), Self::Function { .. } => None }
    }
    pub fn map<U>(&self, mut f: impl FnMut(T) -> U) -> InputType<U> {
        match *self {
            Self::Value(t) => InputType::Value(f(t)),
            Self::Borrow { referent, mutable } => InputType::Borrow { referent: f(referent), mutable },
            Self::Function { extern_c, ref inputs, output } => InputType::Function {
                extern_c, inputs: inputs.iter().copied().map(&mut f).collect(), output: f(output),
            },
        }
    }
}

/// Evaluated primitive data. A fixed array has one element type and
/// its length is exactly the number of values in declaration order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstantBits {
    Scalar(u64),
    Array(self::alloc::sync::Arc<[u64]>),
}

pub const MAX_CONSTANT_ELEMENTS: usize = 65_535;

/// A non-generic implementation head. Record slots are resolved in the
/// defining crate. Primitive identities do not name a local declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TraitSubject<T> {
    Record(u32),
    Scalar(T),
}

/// A struct with a value-namespace constructor. Braced structs have none.
/// A zero-field tuple still takes parentheses and is distinct from a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructCtor { Tuple, Unit }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldType {
    Scalar(super::ScalarType),
    Tuple(Vec<FieldType>),
    /// A resolved target usize. Length does not expand the element tree.
    Array(Box<FieldType>, u64),
    Parameter(u32),
    Record(u32, Vec<FieldType>),
}

/// Shared by borrowed metadata views and the retained native environment.
/// Enum fields inherit the variant's visibility. Shape distinguishes unit,
/// zero-field tuple and zero-field struct variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantDefinition<N> {
    pub name: N,
    pub constructor: Option<StructCtor>,
    pub fields: Vec<(N, FieldType)>,
}

/// Validate a move from each argument into exactly one destination.
/// The inverse stores destination + 1 so zero means unassigned.
pub fn linear_transfer(moves: &[u32], arity: usize) -> bool
// proof: linear_transfer
{
    if arity == 0 || arity > 64 || moves.len() != arity {
        return false;
    }
    let mut inverse = [0usize; 64];
    let mut i = 0usize;
    while i < arity
    // proof: inverse
    {
        let slot = moves[i] as usize;
        if slot >= arity || inverse[slot] != 0 {
            return false;
        }
        inverse[slot] = i + 1;
        i += 1;
    }
    let mut j = 0usize;
    while j < arity
    // proof: image
    {
        if inverse[j] == 0 {
            return false;
        }
        j += 1;
    }
    true
}

/// Shared by declaration completion, the v12 reader and native imports.
/// C union fields overlap. Struct fields have independent storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordLayout { Rust, C, CUnion }
