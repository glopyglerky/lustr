//! Bind the executable's actual Rust metadata and archive inputs before
//! mounting any dependency definitions or linking their native objects.
use std::{collections::{BTreeMap, BTreeSet}, path::{Path, PathBuf}, sync::Arc};

use lustr_metadata_encoder::{Sdk, archive_metadata_matches, archive_object_members};
use object::{Object, ObjectSection, read::archive::ArchiveFile};

use crate::{
    check::collect::Program,
    def,
    diag::Diag,
    driver::imports::{CargoDefinitions, Definitions, Dependency, Emission, ImportedObject},
    intern::Interner,
    library_artifact::unit_object,
    protocol::{ExecutableExtern, ExternMetadata},
    resolve::imports::ResolvedTables,
};

use super::{ImportFailure, Installed, Stamp, imports::{Identity, Import}, macros::{HostMacros, MacroRequest}, stamp};

struct CargoCrate {
    input: ExecutableExtern,
    definitions: Import,
    archive: Option<(Stamp, Dependency)>,
}

pub(super) struct ExecutableImports {
    crates: Vec<CargoCrate>,
    direct: usize,
    pub(super) reused: usize,
    // Only owners of reexported declarations join the semantic environment.
    // Other transitive archives still participate in linking and validation.
    indirect: BTreeSet<usize>,
    searched: Vec<(PathBuf, Option<Stamp>)>,
    objects: Vec<ImportedObject>,
    rust_debug: bool,
    import_llvm: bool,
    macros: Option<Arc<HostMacros>>,
}

impl ExecutableImports {
    pub(super) fn require_pure(&self, linking: bool) -> Result<Vec<super::VerifiedInput>, String> {
        let mut inputs = Vec::with_capacity(self.crates.len());
        if self.macros.is_some() {
            return Err("verification cannot discharge procedural macro effects".into());
        }
        for item in &self.crates {
            let archive = item.archive.as_ref().map(|(_, artifact)| artifact.contents.as_ref());
            if linking && archive.is_none() {
                return Err("verification requires the exact linked dependency".into());
            }
            inputs.push(super::require_verified(&item.definitions, archive)?);
        }
        Ok(inputs)
    }

    pub(super) fn open(
        inputs: &[ExecutableExtern], search_paths: &[PathBuf], installed: &Installed,
        linking: bool, panic_abort: bool, rust_debug: bool, cwd: &Path, previous: Option<&Self>,
    ) -> Result<Self, ImportFailure> {
        let sdk = &installed.sdk;
        let standard = installed.standard.as_deref();
        let mut crates = Vec::new();
        let mut reused = 0;
        let macros = HostMacros::open(inputs, &installed.root, cwd)?;
        for input in inputs.iter().filter(|input| !input.is_host_macro()) {
            if let Some(archive) = &input.archive
                && !archive.is_file()
            {
                return Err(format!("Cargo extern archive is not a file: {}", archive.display()).into());
            }
            let index = crate_index(crates.len())?;
            let old = previous.and_then(|group| group.direct_crates().get(crates.len()))
                .map(|entry| &entry.definitions);
            let definitions = Import::read_for_cargo(&input.metadata, sdk, standard, index,
                &installed.metadata_reader, search_paths, linking, old)?;
            reused += usize::from(old.is_some_and(|item| Arc::ptr_eq(&item.facts, &definitions.facts)));
            crates.push(CargoCrate { input: input.clone(), definitions, archive: None });
        }
        let MetadataGraph { mut crates, direct, indirect, searched } =
            resolve_graph(crates, installed, search_paths, linking, false)?;
        let mut objects = Vec::new();
        let mut import_llvm = false;
        let mut defined = BTreeSet::new();
        let mut required = BTreeSet::new();
        // Bind only the installed core's exact panic entries. Other external
        // references must still close over the supplied dependency graph.
        let overflow: BTreeMap<_, _> = ["add", "sub", "mul"].into_iter().filter_map(|op|
            Some((sdk.overflow_symbol(op)?, format!("lust_panic_{op}_overflow")))).collect();
        for entry in &mut crates {
            let definitions = &entry.definitions;
            let input = &entry.input;
            entry.archive = if let Some(path) = input.archive.as_ref().filter(|_| linking) {
                if !definitions.has_direct_scalar_abi(rust_debug) {
                    if !definitions.has_direct_scalar_abi(true) {
                        return Err("unrepresented linked integer ABI in Cargo extern metadata".into());
                    }
                    import_llvm = true;
                }
                if definitions.requires_abort && !panic_abort {
                    return Err("Cargo archive requires panic=abort but its executable uses panic=unwind".into());
                }
                let before = stamp(path)?;
                let bytes: Arc<[u8]> = match &definitions.embedded_archive {
                    Some(bytes) => bytes.clone(),
                    None => std::fs::read(path).map_err(|e| format!("read Cargo archive {}: {e}", path.display()))?.into(),
                };
                if before != stamp(path)? || !definitions.unchanged(&input.metadata.artifact) {
                    return Err("Cargo metadata/archive pair changed while loading".into());
                }
                let mut available = BTreeSet::new();
                for code in archive_objects(&bytes, definitions)? {
                    let observed = unit_object::symbols(code.as_ref())?;
                    for symbol in observed.defined {
                        if overflow.keys().any(|s| s.as_bytes() == symbol) || !defined.insert(symbol) {
                            return Err("Cargo archive definitions collide".into());
                        }
                    }
                    available.extend(observed.functions);
                    let mut uses_runtime = false;
                    for symbol in observed.undefined {
                        if overflow.keys().any(|s| s.as_bytes() == symbol) {
                            uses_runtime = true;
                        } else {
                            required.insert(symbol);
                        }
                    }
                    if uses_runtime {
                        // Unwind through these Rust ABI frames needs native
                        // exception tables, even with no debug information.
                        import_llvm |= !panic_abort;
                        let (_, bytes) = unit_object::rebind(code.as_ref(), &overflow)?;
                        objects.push(ImportedObject::from(Arc::<[u8]>::from(bytes)));
                    } else {
                        objects.push(code);
                    }
                }
                if !definitions.exported_symbols().all(|symbol| available.contains(symbol.as_bytes())) {
                    return Err("Cargo archive lacks the actual public metadata symbol".into());
                }
                let identity = path.to_str().ok_or("Cargo archive path is not Unicode")?.into();
                Some((before, Dependency { identity, contents: bytes }))
            } else {
                None
            };
        }
        if !required.is_subset(&defined) {
            return Err("the supplied Cargo archives do not close the imported object references".into());
        }
        let resolved = Self { crates, direct, reused, indirect, searched, objects, rust_debug, import_llvm, macros };
        if !resolved.unchanged(inputs, linking, rust_debug) { return Err("Cargo dependencies changed while loading their metadata graph".into()); }
        Ok(resolved)
    }

    pub(super) fn mark_retained(&mut self) { self.reused = self.direct; }

    pub(super) fn unchanged(&self, inputs: &[ExecutableExtern], linking: bool, rust_debug: bool) -> bool {
        if linking && self.rust_debug != rust_debug { return false; }
        let mut libraries = inputs.iter().filter(|input| !input.is_host_macro());
        let mut macros = inputs.iter().filter(|input| input.is_host_macro());
        self.direct_crates().iter().all(|item| libraries.next() == Some(&item.input))
            && libraries.next().is_none()
            && match &self.macros {
                Some(host) => host.unchanged(macros),
                None => macros.next().is_none(),
            }
            && self.crates.iter().all(|item| {
                let input = &item.input;
                item.definitions.unchanged(&input.metadata.artifact)
                    && match (&item.archive, &input.archive) {
                        (Some((before, _)), Some(path)) if linking => stamp(path).is_ok_and(|observed| &observed == before),
                        // A metadata-only request checks each explicit path,
                        // but reads no archive code when full metadata is supplied.
                        (None, Some(path)) if !linking => path.is_file(),
                        (None, None) => true,
                        _ => false,
                    }
            })
            && self.searched.iter().all(|(path, old)| search_stamp(path).is_ok_and(|current| &current == old))
    }

    fn owners(&self) -> impl Iterator<Item = &Import> {
        (0..self.direct).chain(self.indirect.iter().copied()).map(|i| &self.crates[i].definitions)
    }

    pub(super) fn indirect_paths(&self) -> impl Iterator<Item = &Path> {
        self.crates[self.direct..].iter().flat_map(|item| {
            std::iter::once(item.input.metadata.artifact.as_path()).chain(item.input.archive.as_deref())
        })
    }

    fn direct_crates(&self) -> &[CargoCrate] {
        &self.crates[..self.direct]
    }

    pub(super) fn requires_driver(&self) -> bool {
        self.crates.iter().any(|item| item.definitions.requires_driver())
    }

    pub(super) fn has_library_externs(&self) -> bool {
        !self.direct_crates().is_empty()
    }

    pub(super) fn has_procedural_macros(&self) -> bool {
        self.macros.is_some()
    }

    pub(super) fn macro_request(&self) -> Option<MacroRequest<'_>> {
        self.macros.as_deref().map(HostMacros::begin_request)
    }

    pub(super) fn unused_externs(&self, used: &BTreeSet<def::CrateId>) -> Vec<&str> {
        let mut unused = self.direct_crates().iter().map(|item| &item.definitions.facts)
            .filter(|facts| !used.contains(&facts.index)).map(|facts| facts.alias.as_str()).collect::<Vec<_>>();
        if let Some(macros) = &self.macros {
            unused.extend(macros.unused());
            unused.sort_unstable();
        }
        unused
    }
}

// Use the same graph and identity checks for libraries and executables.
// A library needs metadata and dependency stamps, never archived code.
struct MetadataGraph {
    crates: Vec<CargoCrate>,
    direct: usize,
    indirect: BTreeSet<usize>,
    searched: Vec<(PathBuf, Option<Stamp>)>,
}

fn resolve_graph(
    mut crates: Vec<CargoCrate>, installed: &Installed, search_paths: &[PathBuf],
    linking: bool, library: bool,
) -> Result<MetadataGraph, String> {
    let sdk = &installed.sdk;
    let standard = installed.standard.as_deref();
    let mut indices = BTreeMap::new();
    let mut searched = Vec::new();
    for (index, item) in crates.iter().enumerate() {
        if indices.insert(item.definitions.identity.clone(), index).is_some() {
            return Err("duplicate Cargo extern crate identity".into());
        }
    }
    let direct = crates.len();
    let mut index = 0;
    while index < crates.len() {
        for dependency in crates[index].definitions.dependencies.clone() {
            if indices.contains_key(&dependency) { continue; }
            let resolved = find_dependency(&dependency, search_paths, sdk, standard, crate_index(crates.len())?,
                linking, library, &mut searched)?;
            indices.insert(dependency, crates.len());
            crates.push(resolved);
        }
        index += 1;
    }
    require_acyclic(&crates, &indices)?;
    let mut stable = BTreeSet::new();
    for entry in &crates {
        if !stable.insert(entry.definitions.facts.stable) {
            return Err("duplicate Cargo stable crate identity".into());
        }
    }
    let mut indirect = BTreeSet::new();
    // Resolve raw crate numbers and definition slots only within this exact
    // metadata graph. Persist the joined DefId alongside the binding so a
    // changed owner invalidates callers even if the numeric slots coincide.
    for from in 0..direct {
        let pending = std::mem::take(&mut crates[from].definitions.pending_exports);
        for (alias, dep, index, kind) in pending {
            let dependency = crates[from].definitions.dependencies.get(dep).ok_or("unknown export dependency")?;
            let owner = *indices.get(dependency).ok_or("missing export dependency")?;
            let facts = &crates[owner].definitions.facts;
            let &(actual, hash) = crates[owner].definitions.public_items.get(&index)
                .ok_or("reexport does not name a public definition in the declared dependency")?;
            if kind != actual { return Err("reexport kind differs from the original definition".into()); }
            if owner >= direct { indirect.insert(owner); }
            let id = def::DefId { krate: facts.index, hash: def::DefPathHash(hash) };
            Arc::get_mut(&mut crates[from].definitions.facts).ok_or("shared unresolved provider")?
                .imported_exports.push((alias, id));
        }
    }
    for &index in &indirect {
        Arc::get_mut(&mut crates[index].definitions.facts).ok_or("shared unresolved dependency")?
            .transitive = true;
    }
    Ok(MetadataGraph { crates, direct, indirect, searched })
}

pub(super) fn library_graph(
    inputs: &[ExternMetadata], installed: &Installed, search: &[PathBuf],
    previous: Option<&super::libraries::LibraryImports>,
) -> Result<super::libraries::LibraryImports, ImportFailure> {
    let mut entries = Vec::new();
    let mut reused = 0;
    for input in inputs {
        let old = previous.and_then(|group| group.direct_crates().get(entries.len()));
        let id = crate_index(entries.len())?;
        let definitions = Import::read_for_library_at(input, installed, search, id,
            &installed.sdk, installed.standard.as_deref(), old)?;
        reused += usize::from(old.is_some_and(|item| Arc::ptr_eq(&item.facts, &definitions.facts)));
        let input = ExecutableExtern { metadata: input.clone(), archive: None };
        entries.push(CargoCrate { input, definitions, archive: None });
    }
    let MetadataGraph { crates, direct, indirect, searched } =
        resolve_graph(entries, installed, search, false, true)?;
    Ok(super::libraries::LibraryImports {
        crates: crates.into_iter().map(|entry| entry.definitions).collect(),
        direct, reused, indirect, searched,
    })
}

pub(super) fn mount_owners<'a>(
    owners: impl Iterator<Item = &'a Import>, tables: &mut ResolvedTables, interner: &Interner,
) -> Result<(), Diag> {
    tables.executable_import_uses = Some(BTreeSet::new());
    let mut deferred = Vec::new();
    for owner in owners {
        let root = owner.mount_owner(tables, interner)?;
        if !owner.facts.imported_exports.is_empty() {
            deferred.push((root, &owner.facts.imported_exports));
        }
    }
    for (root, aliases) in deferred {
        for (alias, id) in aliases {
            Import::mount_export(tables, interner, root, alias, *id)?;
        }
    }
    Ok(())
}

fn crate_index(count: usize) -> Result<def::CrateId, String> {
    if count >= 4096 { return Err("too many Cargo crate identities".into()); }
    Ok(def::CrateId(count as u32 + 1))
}

pub(super) fn search_stamp(path: &Path) -> Result<Option<Stamp>, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("inspect Cargo metadata {}: {error}", path.display())),
        Ok(_) => stamp(path).map(Some),
    }
}

fn find_dependency(
    dependency: &Identity, search_paths: &[PathBuf], sdk: &Sdk, standard: Option<&Sdk>, index: def::CrateId,
    linking: bool, library: bool, searched: &mut Vec<(PathBuf, Option<Stamp>)>,
) -> Result<CargoCrate, String> {
    // A crate's original filename suffix must remain within one search dir.
    if !dependency.suffix.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)) {
        return Err("invalid Cargo dependency metadata filename".into());
    }
    let stem = format!("lib{}{}", dependency.name, dependency.suffix);
    let mut found: Option<CargoCrate> = None;
    let mut directories = BTreeSet::new();
    for directory in search_paths {
        if !directories.insert(directory) { continue; }
        // Prefer the ordinary full metadata file. An archive may also be
        // a complete source of metadata, and missing paths still affect
        // future lookup of this exact recorded crate identity.
        for extension in ["rmeta", "rlib"] {
            let path = directory.join(format!("{stem}.{extension}"));
            let before = search_stamp(&path)?;
            let present = before.is_some();
            searched.push((path.clone(), before));
            if !present { continue; }
            let metadata = ExternMetadata { alias: dependency.name.clone(), artifact: path.clone() };
            let Ok(definitions) = Import::read(&metadata, sdk, standard, index, !library) else { continue; };
            if &definitions.identity != dependency { continue; }
            if found.is_some() {
                return Err(format!("multiple Cargo metadata files match {}", dependency.name));
            }
            let input = ExecutableExtern { metadata, archive: linking.then(|| path.with_extension("rlib")) };
            found = Some(CargoCrate { input, definitions, archive: None });
            break;
        }
    }
    found.ok_or_else(|| format!("no matching Cargo metadata for transitive crate {}", dependency.name))
}

fn require_acyclic(crates: &[CargoCrate], indices: &BTreeMap<Identity, usize>) -> Result<(), String> {
    let mut entered = vec![false; crates.len()];
    let mut complete = vec![false; crates.len()];
    for root in 0..crates.len() {
        let mut pending = vec![(root, false)];
        while let Some((index, leaving)) = pending.pop() {
            if complete[index] { continue; }
            if leaving {
                complete[index] = true;
            } else {
                if entered[index] { return Err("Cargo metadata dependency graph contains a cycle".into()); }
                entered[index] = true;
                pending.push((index, true));
                for dependency in &crates[index].definitions.dependencies {
                    pending.push((indices[dependency], false));
                }
            }
        }
    }
    Ok(())
}

fn archive_section<'a>(data: &'a [u8], section: &str) -> Result<&'a [u8], String> {
    let wrapper = object::File::parse(data).map_err(|e| e.to_string())?;
    wrapper.section_by_name(section).ok_or("original Rust archive metadata section absent")?.data().map_err(|e| e.to_string())
}

pub(super) fn embedded_metadata(bytes: &[u8]) -> Result<&[u8], String> {
    let archive = ArchiveFile::parse(bytes).map_err(|e| e.to_string())?;
    let member = archive.members().next().ok_or("missing Rust archive metadata member")?.map_err(|e| e.to_string())?;
    if member.name() != b"lib.rmeta" {
        return Err("unexpected Rust archive metadata member".into());
    }
    archive_section(member.data(bytes).map_err(|e| e.to_string())?, ".rmeta")
}

fn archive_objects<'a>(bytes: &'a Arc<[u8]>, definitions: &Import) -> Result<Vec<ImportedObject>, String> {
    let archive = ArchiveFile::parse(bytes.as_ref()).map_err(|e| e.to_string())?;
    let mut members = archive.members();
    let mut section = |name: &[u8], section: &str| -> Result<&'a [u8], String> {
        let member = members.next().ok_or("missing Rust archive metadata member")?.map_err(|e| e.to_string())?;
        if member.name() != name {
            return Err("unexpected Rust archive metadata member".into());
        }
        archive_section(member.data(bytes.as_ref()).map_err(|e| e.to_string())?, section)
    };
    let metadata = section(b"lib.rmeta", ".rmeta")?;
    if !archive_metadata_matches(&definitions.metadata, metadata, &definitions.identity.name) {
        return Err("Cargo archive and full metadata disagree".into());
    }
    let links = section(b"lib.rmeta-link", ".rmeta-link")?;
    let names = archive_object_members(links).ok_or("original Rust link metadata inventory is not represented")?;
    if names.is_empty() != definitions.code_free {
        return Err("Rust link metadata object inventory does not match the checked provider".into());
    }
    let mut objects = Vec::new();
    let mut seen = BTreeSet::new();
    for name in names {
        let member = members.next().ok_or("missing object named in Rust link metadata")?.map_err(|e| e.to_string())?;
        if name.as_bytes() != member.name() || !name.ends_with(".o") || !seen.insert(name) {
            return Err("actual Cargo archive objects differ from the Rust link metadata".into());
        }
        objects.push(ImportedObject::member(bytes, member.file_range())?);
    }
    if members.next().is_some() {
        return Err("Cargo archive has unrepresented object inventory".into());
    }
    Ok(objects)
}

impl Definitions for ExecutableImports {
    fn direct_metadata_work(&self) -> (usize, usize) { (self.direct - self.reused, self.reused) }
    fn requires_import_llvm(&self) -> bool { self.import_llvm }

    fn cargo_extern_matches(&self, alias: &str, name: &str) -> bool {
        self.direct_crates().iter().map(|item| &item.definitions.facts)
            .any(|facts| facts.alias == alias && facts.crate_name == name)
    }

    fn mount(&self, tables: &mut ResolvedTables, interner: &Interner) -> Result<(), Diag> {
        mount_owners(self.owners(), tables, interner)
    }

    fn install(&self, program: &mut Program) -> Result<(), Vec<Diag>> {
        for owner in self.owners() {
            owner.install(program)?;
        }
        Ok(())
    }

    fn validate_checked(&self, program: &Program) -> Result<(), String> {
        for owner in self.owners() {
            owner.validate_checked(program)?;
        }
        Ok(())
    }

    fn dependencies(&self) -> Vec<Dependency> {
        self.crates
            .iter()
            .flat_map(|item| {
                let mut deps = item.definitions.dependencies();
                if let Some((_, archive)) = &item.archive
                    && item.input.archive.as_ref() != Some(&item.input.metadata.artifact)
                {
                    deps.push(Dependency { identity: archive.identity.clone(), contents: archive.contents.clone() });
                }
                deps
            })
            .chain(self.macros.iter().flat_map(|macros| macros.dependencies()))
            .collect()
    }

    fn cargo_definitions(&self) -> Option<Vec<Arc<CargoDefinitions>>> {
        if self.macros.is_some() { return None; }
        Some(self.owners().map(|owner| owner.facts.clone()).collect())
    }

    fn procedural_macros(&self) -> Option<Arc<dyn crate::expand::ProceduralMacros>> {
        self.macros.clone().map(|macros| macros as Arc<dyn crate::expand::ProceduralMacros>)
    }

    fn take_emission(&self) -> Result<Box<dyn Emission + 'static>, String> {
        Ok(Box::new(Objects(self.objects.clone())))
    }
}

struct Objects(Vec<ImportedObject>);
impl Emission for Objects {
    fn emit(self: Box<Self>) -> Result<Vec<ImportedObject>, String> {
        Ok(self.0)
    }
}
