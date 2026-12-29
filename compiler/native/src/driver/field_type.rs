//! Checked, by-value field types shared by the native declaration and
//! metadata layers. Each supplies its own scalar identities. Record slots
//! always refer to the defining crate, never to a session-local AdtId.
extern crate alloc;
use self::alloc::{boxed::Box, vec::Vec};

/// Evaluated primitive data. A fixed array has one element type and
/// its length is exactly the number of values in declaration order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstantBits {
    Scalar(u64),
    Array(self::alloc::sync::Arc<[u64]>),
}

pub const MAX_CONSTANT_ELEMENTS: usize = 65_535;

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
