use alloc::{collections::{BTreeMap, BTreeSet}, string::String, vec::Vec};

use crate::{NativeId, ScalarCrate};

/// Facts supplied by the original-reader-qualified host SDK context. This is a
/// data record, not a certificate derived from a user-provided success flag.
#[derive(Clone, Eq, PartialEq)]
pub struct SdkDependency {
    pub name: String,
    pub hash: [u8; 16],
    pub host_hash: Option<[u8; 16]>,
    pub kind: u8,
    pub is_private: bool,
    pub extra_filename: String,
}

/// Immutable SDK facts retained by the serializer. The host adapter establishes
/// their artifact and original-reader provenance before calling `from_facts`.
/// This core type performs no file IO, JSON decoding or subprocess invocation.
#[derive(Clone, Eq, PartialEq)]
pub struct Sdk {
    pub(crate) cfg_version: String,
    pub(crate) dependencies: Vec<SdkDependency>,
    pub(crate) receipt_hash: [u8; 32],
    pub(crate) dependency_functions: BTreeSet<NativeId>,
    pub(crate) dependency_constants: BTreeMap<NativeId, (u32, u32)>,
    pub(crate) direct_dependency: Vec<[u8; 16]>,
    pub(crate) standard: bool,
    pub(crate) core_size_traits: Option<[usize; 2]>,
}

/// Validated dependency facts retained independently of the artifact buffer.
/// The complete input was decoded once against the provider's own SDK.
pub struct ScalarImport {
    dependency: SdkDependency,
    functions: Vec<NativeId>,
    constants: Vec<(NativeId, u32)>,
}

impl ScalarImport {
    pub fn from_leaf(leaf: &ScalarCrate<'_>) -> Option<Self> {
        if !leaf.dependencies.is_empty() { return None; }
        Some(Self::from_graph_node(leaf))
    }

    /// The graph owner must bind the complete dependency list before this
    /// interface can supply identities to the consumer's metadata context.
    pub fn from_graph_node(leaf: &ScalarCrate<'_>) -> Self {
        Self {
            dependency: SdkDependency {
                name: leaf.name.into(), hash: leaf.svh, host_hash: None,
                kind: 2, is_private: false, extra_filename: leaf.filename_suffix.into(),
            },
            constants: leaf.constants.iter().map(|c| (NativeId {
                krate: leaf.stable_id, path: c.path_hash,
            }, c.index)).collect(),
            functions: leaf.functions.iter().map(|function| NativeId {
                krate: leaf.stable_id, path: function.path_hash,
            }).collect(),
        }
    }
}

impl Sdk {
    /// Check the represented context shape. Actual SDK artifact qualification
    /// belongs to the original construction receipt and host adapter; arbitrary
    /// values passed here do not establish compiler or SDK correctness.
    pub fn from_facts(cfg_version: String, dependencies: Vec<SdkDependency>, receipt_hash: [u8; 32]) -> Result<Self, String> {
        let expected = [("core", false), ("compiler_builtins", true)];
        if cfg_version != "1.102.0-nightly (5b7b37aef 2026-11-08)" || dependencies.len() != expected.len() {
            return Err("metadata SDK version or dependency closure is not represented".into());
        }
        for (dep, (name, private)) in dependencies.iter().zip(expected) {
            if dep.name != name
                || dep.is_private != private
                || dep.kind != 2
                || dep.host_hash.is_some()
                || dep.extra_filename.len() != 17
                || !dep.extra_filename.starts_with('-')
                || !dep.extra_filename.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            {
                return Err("metadata SDK dependency facts differ from the qualified scope".into());
            }
        }
        Ok(Self { cfg_version, dependencies, receipt_hash, dependency_functions: BTreeSet::new(), dependency_constants: BTreeMap::new(),
            direct_dependency: Vec::new(), standard: false, core_size_traits: None })
    }

    /// Keep the language-item identities recorded by the authenticated core
    /// artifact, whose exact digest the host checked before this call.
    pub fn with_core_metadata(mut self, artifact: &[u8]) -> Self {
        self.core_size_traits = self.dependencies.iter().find(|dependency| dependency.name == "core")
            .and_then(|core| crate::extern_metadata::read_core_size_traits(artifact, &self.cfg_version, &core.hash));
        self
    }

    /// Reuse the authenticated core lang items when both prelude
    /// inventories bind the identical artifact. Crate numbers stay local.
    pub fn with_shared_core(mut self, other: &Self) -> Result<Self, String> {
        let core = self.dependencies.iter().find(|d| d.name == "core");
        if self.cfg_version != other.cfg_version || core.is_none() || core != other.dependencies.iter().find(|d| d.name == "core") {
            return Err("metadata contexts refer to different core libraries".into());
        }
        self.core_size_traits = other.core_size_traits;
        Ok(self)
    }

    pub(crate) fn core_ordinal(&self) -> Option<usize> {
        self.dependencies.iter().position(|dep| dep.name == "core").map(|index| index + 1)
    }

    /// A separate construction-qualified std prelude and runtime dependency
    /// inventory. The host must authenticate the receipt before supplying it.
    pub fn from_standard_facts(cfg_version: String, dependencies: Vec<SdkDependency>, receipt_hash: [u8; 32]) -> Result<Self, String> {
        let names: BTreeSet<_> = dependencies.iter().map(|dependency| dependency.name.as_str()).collect();
        if cfg_version != "1.102.0-nightly (5b7b37aef 2026-11-08)"
            || dependencies.len() != 19 || names.len() != dependencies.len()
            || dependencies[0].name != "std" || dependencies[0].is_private
            || dependencies[1].name != "core" || dependencies[1].is_private
            || dependencies[18].name != "panic_unwind" || !dependencies[18].is_private
            || dependencies.iter().enumerate().any(|(index, dep)| {
                dep.kind != if index == 18 { 1 } else { 2 } || dep.host_hash.is_some()
                    || dep.extra_filename.len() != 17 || !dep.extra_filename.starts_with('-')
                    || !dep.extra_filename.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            })
        {
            return Err("standard metadata SDK facts differ from the pinned dependency closure".into());
        }
        Ok(Self { cfg_version, dependencies, receipt_hash, dependency_functions: BTreeSet::new(), dependency_constants: BTreeMap::new(),
            direct_dependency: Vec::new(), standard: true, core_size_traits: None })
    }

    /// Join an actual direct leaf dependency to the observed pinned Cargo library closure.
    pub fn with_scalar_leaf(&self, leaf: &ScalarCrate<'_>) -> Option<Self> {
        let mut result = self.clone();
        result.add_scalar_import(&ScalarImport::from_leaf(leaf)?)?;
        Some(result)
    }

    pub fn add_scalar_import(&mut self, import: &ScalarImport) -> Option<()> {
        // The pinned compiler registers a no_std leaf after core for a
        // no_std consumer, and after the implicit std closure for a std root.
        let ordinal = match (self.standard, self.dependencies.len()) {
            (false, count) if count == 2 + self.direct_dependency.len() => 1 + self.direct_dependency.len(),
            (true, count) if count == 19 + self.direct_dependency.len() => count,
            _ => return None,
        };
        if self.dependencies.iter().any(|dep| dep.name == import.dependency.name) {
            return None;
        }
        // SDK slots are zero based. Encoded crate zero is the provider itself.
        let krate = u32::try_from(ordinal + 1).ok()?;
        if import.constants.iter().any(|(id, _)| self.dependency_constants.contains_key(id)) { return None; }
        for &(id, index) in &import.constants {
            self.dependency_constants.insert(id, (krate, index));
        }
        self.dependencies.insert(ordinal, import.dependency.clone());
        self.dependency_functions.extend(import.functions.iter().copied());
        self.direct_dependency.push(import.dependency.hash);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IntegerType, extern_metadata::ScalarFunction};

    #[test]
    fn multiple_direct_dependencies_preserve_each_identity_and_call() {
        let dependency = |name: &str, is_private| SdkDependency {
            name: name.into(), hash: [1; 16], host_hash: None, kind: 2, is_private,
            extra_filename: String::new(),
        };
        let sdk = Sdk {
            cfg_version: String::new(), dependencies: alloc::vec![dependency("core", false), dependency("compiler_builtins", true)],
            receipt_hash: [0; 32], dependency_functions: BTreeSet::new(), dependency_constants: BTreeMap::new(), direct_dependency: Vec::new(),
            standard: false, core_size_traits: None,
        };
        let leaf = |name, id| ScalarCrate {
            code_free: false,
            name, stable_id: id, svh: [id as u8; 16], filename_suffix: "-hash", requires_abort: false, records: Vec::new(), reexports: Vec::new(), imported_constants: Vec::new(),
            constants: alloc::vec![crate::extern_metadata::ScalarConstant {
                index: 2, name: "LIMIT", path_hash: id + 200,
                ty: crate::ScalarType::Integer(IntegerType::U64), bits: 42,
            }],
            functions: alloc::vec![ScalarFunction { const_body: None, impl_ordinal: 0, name: "run", path_hash: id + 100,
                parameters: alloc::vec![crate::ScalarType::Integer(IntegerType::U64)], result: crate::ScalarType::Integer(IntegerType::U64) }], dependencies: Vec::new(),
        };
        let first = sdk.with_scalar_leaf(&leaf("left", 10)).unwrap();
        let second = first.with_scalar_leaf(&leaf("right", 20)).unwrap();
        assert_eq!(second.dependencies.iter().map(|dep| dep.name.as_str()).collect::<Vec<_>>(),
            ["core", "left", "right", "compiler_builtins"]);
        assert_eq!(second.direct_dependency, [[10;16], [20;16]]);
        assert_eq!(second.dependency_constants[&NativeId { krate: 10, path: 210 }], (2, 2));
        assert_eq!(second.dependency_constants[&NativeId { krate: 20, path: 220 }], (3, 2));
        assert!(second.with_scalar_leaf(&leaf("collision", 10)).is_none());
        assert!(second.dependency_functions.contains(&NativeId { krate: 10, path: 110 }));
        assert!(second.dependency_functions.contains(&NativeId { krate: 20, path: 120 }));
        assert!(second.with_scalar_leaf(&leaf("left", 30)).is_none());
        assert_eq!(first.direct_dependency, [[10;16]]);
        assert_eq!(sdk.dependencies.len(), 2);
    }
}
