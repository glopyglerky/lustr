//! Checked direct library inputs in Cargo alias order.
use std::{path::PathBuf, sync::Arc};
use crate::{check::collect::Program, def, diag::Diag, driver::imports::{CargoDefinitions, Definitions, Dependency, Emission}, intern::Interner, protocol::ExternMetadata, resolve::imports::ResolvedTables};
use super::{ImportFailure, Installed, imports::Import};
pub(super) struct LibraryImports {
    pub(super) crates: Vec<Import>,

}
impl LibraryImports {
    pub(super) fn open(inputs: &[ExternMetadata], installed: &Installed, search: &[PathBuf]) -> Result<Self, ImportFailure> {
        let mut identities = std::collections::BTreeSet::new();
        let mut crates = Vec::new();
        for (i, input) in inputs.iter().enumerate() {
            let item = Import::read_for_library_at(input, installed, search, def::CrateId(i as u32 + 1), &installed.sdk, installed.standard.as_deref())?;
            if !identities.insert(item.facts.stable) {
                return Err("duplicate direct library crate identity".into());
            }
            crates.push(item);
        }
        let group = Self { crates };
        if !group.unchanged(inputs) { return Err("library inputs changed while loading".into()); }
        Ok(group)
    }
    pub(super) fn unchanged(&self, inputs: &[ExternMetadata]) -> bool {
        self.crates.len() == inputs.len() && self.crates.iter().zip(inputs).all(|(item,input)|
            item.facts.alias == input.alias && item.unchanged(&input.artifact))
    }
    pub(super) fn has_direct_scalar_abi(&self, rust_debug: bool) -> bool {
        self.crates.iter().all(|item| item.has_direct_scalar_abi(rust_debug))
    }
}
impl Definitions for LibraryImports {
    fn cargo_crate_name(&self) -> Option<&str> { (self.crates.len() == 1).then(|| self.crates[0].facts.crate_name.as_str()) }
    fn cargo_extern_matches(&self, alias: &str, name: &str) -> bool {
        self.crates.iter().any(|item| item.facts.alias == alias && item.facts.crate_name == name)
    }
    fn mount(&self, tables: &mut ResolvedTables, interner: &Interner) -> Result<(), Diag> {
        for item in &self.crates { item.mount(tables, interner)?; } Ok(())
    }
    fn install(&self, program: &mut Program) -> Result<(), Vec<Diag>> {
        for item in &self.crates { item.install(program)?; } Ok(())
    }
    fn validate_checked(&self, program: &Program) -> Result<(), String> {
        for item in &self.crates { item.validate_checked(program)?; } Ok(())
    }
    fn dependencies(&self) -> Vec<Dependency> { self.crates.iter().flat_map(Definitions::dependencies).collect() }
    fn cargo_definitions(&self) -> Option<Vec<Arc<CargoDefinitions>>> { Some(self.crates.iter().map(|item| item.facts.clone()).collect()) }
    fn take_emission(&self) -> Result<Box<dyn Emission + 'static>, String> { Err("Cargo links library dependencies at their final consumer".into()) }
}
