//! Checked, by-value field types shared by the native declaration and
//! metadata layers. Each supplies its own scalar identities. Record slots
//! always refer to the defining crate, never to a session-local AdtId.
extern crate alloc;
use self::alloc::{boxed::Box, vec::Vec};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldType {
    Scalar(super::ScalarType),
    Tuple(Vec<FieldType>),
    /// A resolved target usize. Length does not expand the element tree.
    Array(Box<FieldType>, u64),
    Parameter(u32),
    Record(u32, Vec<FieldType>),
}
