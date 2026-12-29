//! Direct inputs in Cargo alias order, followed by their validated dependency closure.
use std::{path::PathBuf, sync::Arc};
use crate::{check::collect::Program, def, diag::Diag, driver::imports::{CargoDefinitions, Definitions, Dependency, Emission}, intern::Interner, protocol::ExternMetadata, resolve::imports::ResolvedTables};
use super::{ImportFailure, Installed, imports::Import};
pub(super) struct LibraryImports {
    pub(super) crates: Vec<Import>,
    pub(super) direct: usize,
    pub(super) reused: usize,
    pub(super) indirect: std::collections::BTreeSet<usize>,
    pub(super) searched: Vec<(PathBuf, Option<super::Stamp>)>,
}
impl LibraryImports {
    pub(super) fn open(inputs: &[ExternMetadata], installed: &Installed, search: &[PathBuf], previous: Option<&Self>) -> Result<Self, ImportFailure> {
        let group = super::executable::library_graph(inputs, installed, search, previous)?;
        if !group.unchanged(inputs) { return Err("library inputs changed while loading".into()); }
        Ok(group)
    }
    pub(super) fn unchanged(&self, inputs: &[ExternMetadata]) -> bool {
        self.direct == inputs.len() && self.direct_crates().iter().zip(inputs).all(|(item,input)|
            item.facts.alias == input.alias && item.unchanged(&input.artifact))
            && self.crates[self.direct..].iter().all(|item|
                item.unchanged(std::path::Path::new(&item.artifact_identity)))
            && self.searched.iter().all(|(path, stamp)|
                super::executable::search_stamp(path).is_ok_and(|current| &current == stamp))
    }
    pub(super) fn direct_crates(&self) -> &[Import] { &self.crates[..self.direct] }
    fn owners(&self) -> impl Iterator<Item = &Import> {
        self.direct_crates().iter().chain(self.indirect.iter().map(|&i| &self.crates[i]))
    }
    pub(super) fn has_direct_scalar_abi(&self, rust_debug: bool) -> bool {
        self.owners().all(|item| item.has_direct_scalar_abi(rust_debug))
    }
}
impl Definitions for LibraryImports {
    fn direct_metadata_work(&self) -> (usize, usize) { (self.direct - self.reused, self.reused) }
    fn cargo_crate_name(&self) -> Option<&str> { (self.direct == 1).then(|| self.crates[0].facts.crate_name.as_str()) }
    fn cargo_extern_matches(&self, alias: &str, name: &str) -> bool {
        self.direct_crates().iter().any(|item| item.facts.alias == alias && item.facts.crate_name == name)
    }
    fn mount(&self, tables: &mut ResolvedTables, interner: &Interner) -> Result<(), Diag> {
        super::executable::mount_owners(self.owners(), tables, interner)
    }
    fn install(&self, program: &mut Program) -> Result<(), Vec<Diag>> {
        for item in self.owners() { item.install(program)?; } Ok(())
    }
    fn validate_checked(&self, program: &Program) -> Result<(), String> {
        for item in self.owners() { item.validate_checked(program)?; } Ok(())
    }
    fn dependencies(&self) -> Vec<Dependency> { self.crates.iter().flat_map(Definitions::dependencies).collect() }
    fn cargo_definitions(&self) -> Option<Vec<Arc<CargoDefinitions>>> { Some(self.owners().map(|item| item.facts.clone()).collect()) }
    fn take_emission(&self) -> Result<Box<dyn Emission + 'static>, String> { Err("Cargo links library dependencies at their final consumer".into()) }
}
