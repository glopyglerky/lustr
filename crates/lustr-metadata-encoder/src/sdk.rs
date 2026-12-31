use alloc::{collections::{BTreeMap, BTreeSet}, string::String, vec::Vec};

use crate::{NativeId, PublicKind, ScalarCrate};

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
    pub(crate) target: crate::MetadataTarget,
    pub(crate) cfg_version: String,
    pub(crate) dependencies: Vec<SdkDependency>,
    pub(crate) receipt_hash: [u8; 32],
    pub(crate) dependency_items: BTreeMap<NativeId, (PublicKind, u32, u32)>,
    pub(crate) direct_dependency: Vec<[u8; 16]>,
    pub(crate) standard: bool,
    pub(crate) core_size_traits: Option<[usize; 2]>,
    core_stable: Option<u64>,
}

/// Validated dependency facts retained independently of the artifact buffer.
/// The complete input was decoded once against the provider's own SDK.
pub struct ScalarImport {
    target: crate::MetadataTarget,
    standard: bool,
    dependency: SdkDependency,
    items: Vec<(NativeId, PublicKind, usize)>,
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
            target: leaf.target,
            standard: leaf.standard,
            dependency: SdkDependency {
                name: leaf.name.into(), hash: leaf.svh, host_hash: None,
                kind: 2, is_private: false, extra_filename: leaf.filename_suffix.into(),
            },
            items: leaf.public_items.iter().map(|(&index, &(kind, path))| {
                (NativeId { krate: leaf.stable_id, path }, kind, index)
            }).collect(),
        }
    }
}

impl Sdk {
    /// Check the represented context shape. Actual SDK artifact qualification
    /// belongs to the original construction receipt and host adapter; arbitrary
    /// values passed here do not establish compiler or SDK correctness.
    pub fn from_facts(cfg_version: String, dependencies: Vec<SdkDependency>, receipt_hash: [u8; 32]) -> Result<Self, String> {
        Self::from_target_facts(crate::MetadataTarget::LinuxX86_64, cfg_version, dependencies, receipt_hash)
    }

    pub fn target(&self) -> crate::MetadataTarget { self.target }

    pub fn from_target_facts(target: crate::MetadataTarget, cfg_version: String, dependencies: Vec<SdkDependency>, receipt_hash: [u8; 32]) -> Result<Self, String> {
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
        Ok(Self { target, cfg_version, dependencies, receipt_hash, dependency_items: BTreeMap::new(),
            direct_dependency: Vec::new(), standard: false, core_stable: None, core_size_traits: None })
    }

    /// Keep the language-item identities recorded by the authenticated core
    /// artifact, whose exact digest the host checked before this call.
    pub fn with_core_metadata(mut self, artifact: &[u8]) -> Self {
        self.load_core_identity(artifact, artifact, artifact.len());
        self
    }

    /// The pinned SDK stores the lang items near the header and CrateRoot
    /// near the footer. The host authenticates every byte, including the
    /// intervening data. Offsets remain relative to the whole artifact.
    pub fn with_core_windows(mut self, head: &[u8], tail: &[u8], len: usize) -> Result<Self, String> {
        self.load_core_identity(head, tail, len);
        self.core_stable.ok_or("pinned core identity is outside authenticated SDK windows")?;
        Ok(self)
    }

    fn load_core_identity(&mut self, head: &[u8], tail: &[u8], len: usize) {
        let identity = self.dependencies.iter().find(|dependency| dependency.name == "core")
            .and_then(|core| crate::extern_metadata::read_core_identity(head, tail, len, &self.cfg_version, &core.hash, self.target));
        (self.core_stable, self.core_size_traits) = identity.unzip();
    }

    pub fn with_core_metadata_checked(self, artifact: &[u8]) -> Result<Self, String> {
        let sdk = self.with_core_metadata(artifact);
        if sdk.core_stable.is_none() || sdk.core_size_traits.is_none() {
            return Err("core metadata target or language-item identity is not represented".into());
        }
        Ok(sdk)
    }

    /// Reuse the authenticated core lang items when both prelude
    /// inventories bind the identical artifact. Crate numbers stay local.
    pub fn with_shared_core(mut self, other: &Self) -> Result<Self, String> {
        let core = self.dependencies.iter().find(|d| d.name == "core");
        if self.target != other.target || self.cfg_version != other.cfg_version || core.is_none() || core != other.dependencies.iter().find(|d| d.name == "core") {
            return Err("metadata contexts refer to different core libraries".into());
        }
        self.core_stable = other.core_stable;
        self.core_size_traits = other.core_size_traits;
        Ok(self)
    }

    /// The symbol must identify this exact core, including its crate disambiguator.
    pub fn overflow_symbol(&self, op: &str) -> Option<String> {
        if !matches!(op, "add" | "sub" | "mul") { return None; }
        Some(crate::identity::overflow_symbol(op, self.core_stable?))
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
        Ok(Self { target: crate::MetadataTarget::LinuxX86_64, cfg_version, dependencies, receipt_hash, dependency_items: BTreeMap::new(),
            direct_dependency: Vec::new(), standard: true, core_stable: None, core_size_traits: None })
    }

    /// Join an actual direct leaf dependency to the observed pinned Cargo library closure.
    pub fn with_scalar_leaf(&self, leaf: &ScalarCrate<'_>) -> Option<Self> {
        let mut result = self.clone();
        result.add_scalar_import(&ScalarImport::from_leaf(leaf)?)?;
        Some(result)
    }

    pub fn add_scalar_import(&mut self, import: &ScalarImport) -> Option<()> {
        if self.target != import.target { return None; }
        // A no_std root cannot silently omit a dependency's std closure.
        if import.standard && !self.standard { return None; }
        // Register user definitions after the consumer's implicit prelude.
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
        let mut seen = BTreeSet::new();
        if import.items.iter().any(|&(id, _, index)| index == 0 || u32::try_from(index).is_err()
            || self.dependency_items.contains_key(&id) || !seen.insert(id)) { return None; }
        for &(id, kind, index) in &import.items {
            self.dependency_items.insert(id, (kind, krate, index as u32));
        }
        self.dependencies.insert(ordinal, import.dependency.clone());
        self.direct_dependency.push(import.dependency.hash);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IntegerType, extern_metadata::ScalarFunction};

    #[test]
    fn target_identity_cannot_be_joined_across_sdk_contexts() {
        let dependencies = || alloc::vec![
            SdkDependency {name:"core".into(),hash:[1;16],host_hash:None,kind:2,is_private:false,extra_filename:"-0000000000000001".into()},
            SdkDependency {name:"compiler_builtins".into(),hash:[2;16],host_hash:None,kind:2,is_private:true,extra_filename:"-0000000000000002".into()},
        ];
        let version="1.102.0-nightly (5b7b37aef 2026-11-08)";
        let linux=Sdk::from_facts(version.into(),dependencies(),[0;32]).unwrap();
        let darwin=Sdk::from_target_facts(crate::MetadataTarget::DarwinArm64,version.into(),dependencies(),[0;32]).unwrap();
        assert_eq!(linux.target(),crate::MetadataTarget::LinuxX86_64);
        assert!(linux.with_shared_core(&darwin).is_err());
        assert!(crate::MetadataTarget::from_triple("x86_64-apple-darwin").is_none());
        assert!(darwin.with_core_metadata_checked(b"unverified").is_err());
    }

    #[test]
    fn multiple_direct_dependencies_preserve_each_identity_and_call() {
        let dependency = |name: &str, is_private| SdkDependency {
            name: name.into(), hash: [1; 16], host_hash: None, kind: 2, is_private,
            extra_filename: String::new(),
        };
        let sdk = Sdk {
            target: crate::MetadataTarget::LinuxX86_64,
            cfg_version: String::new(), dependencies: alloc::vec![dependency("core", false), dependency("compiler_builtins", true)],
            receipt_hash: [0; 32], dependency_items: BTreeMap::new(), direct_dependency: Vec::new(),
            standard: false, core_stable: None, core_size_traits: None,
        };
        let leaf = |name, id| ScalarCrate {
            target: crate::MetadataTarget::LinuxX86_64,
            standard: false,
            code_free: false,
            public_items: BTreeMap::from([(1, (PublicKind::Function, id + 100)), (2, (PublicKind::Constant, id + 200))]),
            name, stable_id: id, svh: [id as u8; 16], filename_suffix: "-hash", requires_abort: false, aliases: Vec::new(), templates: Vec::new(), traits: Vec::new(), records: Vec::new(), reexports: Vec::new(), imported_exports: Vec::new(),
            constants: alloc::vec![crate::extern_metadata::ScalarConstant {
                module: None, name: "LIMIT", path_hash: id + 200,
                ty: crate::ScalarType::Integer(IntegerType::U64), bits: crate::ConstantBits::Scalar(42),
            }],
            functions: alloc::vec![ScalarFunction { no_mangle: false, extern_c: false, module: None, const_body: None, impl_ordinal: 0, name: "run", path_hash: id + 100,
                parameters: alloc::vec![crate::InputType::Value(crate::ScalarType::Integer(IntegerType::U64))], result: crate::ScalarType::Integer(IntegerType::U64) }], dependencies: Vec::new(),
        };
        let first = sdk.with_scalar_leaf(&leaf("left", 10)).unwrap();
        let second = first.with_scalar_leaf(&leaf("right", 20)).unwrap();
        assert_eq!(second.dependencies.iter().map(|dep| dep.name.as_str()).collect::<Vec<_>>(),
            ["core", "left", "right", "compiler_builtins"]);
        assert_eq!(second.direct_dependency, [[10;16], [20;16]]);
        assert_eq!(second.dependency_items[&NativeId { krate: 10, path: 210 }], (PublicKind::Constant, 2, 2));
        assert_eq!(second.dependency_items[&NativeId { krate: 20, path: 220 }], (PublicKind::Constant, 3, 2));
        assert!(second.with_scalar_leaf(&leaf("collision", 10)).is_none());
        assert!(second.dependency_items.contains_key(&NativeId { krate: 10, path: 110 }));
        assert!(second.dependency_items.contains_key(&NativeId { krate: 20, path: 120 }));
        assert!(second.with_scalar_leaf(&leaf("left", 30)).is_none());
        assert_eq!(first.direct_dependency, [[10;16]]);
        assert_eq!(sdk.dependencies.len(), 2);
    }
}
