//! Public retained library owner. Transport is outside this module. One native
//! preparation supplies both emitted code and completed metadata facts.
use crate::{diag,driver,protocol};
use crate::library_artifact::{Context,Service};
use lustr_metadata_encoder as metadata;
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::{collections::BTreeMap,fs,io::Write,path::{Path,PathBuf},sync::{Arc,OnceLock,atomic::{AtomicU64,Ordering}}};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
#[path="unit_publication.rs"]
mod publication;
#[path="public_library_import.rs"]
mod imports;
#[path="public_library_imports.rs"]
mod libraries;
#[path="public_executable_import.rs"]
mod executable;
#[path="public_macro_import.rs"]
mod macros;
#[path="public_metadata_query.rs"]
mod metadata_query;
static REQUESTS:AtomicU64=AtomicU64::new(0);
static SDK_LOADS:AtomicU64=AtomicU64::new(0);
static OWNER_START:OnceLock<Option<String>>=OnceLock::new();
static INSTALLED:OnceLock<Result<Arc<Installed>,String>>=OnceLock::new();

pub(crate) enum ImportFailure {
    Invalid(String),
    RequiresRust(&'static str),
}

impl From<String> for ImportFailure {
    fn from(error: String) -> Self { Self::Invalid(error) }
}

impl From<&str> for ImportFailure {
    fn from(error: &str) -> Self { Self::Invalid(error.to_owned()) }
}

impl ImportFailure {
    fn message(&self) -> &str {
        match self {
            Self::Invalid(error) => error,
            Self::RequiresRust(error) => error,
        }
    }
}

// Proofs are capabilities held by this compiler process. A file claiming
// to carry a proof is never an authority. Both halves of a linked input
// must match a pair actually proved and published together by this worker.
type VerifiedInput = (String, Option<String>);
// Evict one generation at a time. Republishing an identity renews its
// lifetime. Removing an older overlapping set must not revoke the new one.
#[derive(Default)]
struct VerifiedGenerations {
    generations: std::collections::VecDeque<Vec<VerifiedInput>>,
    live: BTreeMap<VerifiedInput, usize>,
}

impl VerifiedGenerations {
    fn admit(&mut self, generation: Vec<VerifiedInput>, limit: usize) {
        for key in &generation { *self.live.entry(key.clone()).or_default() += 1; }
        self.generations.push_back(generation);
        while self.generations.len() > limit {
            for key in self.generations.pop_front().unwrap() {
                let refs = self.live.get_mut(&key).unwrap();
                *refs -= 1;
                if *refs == 0 { self.live.remove(&key); }
            }
        }
    }
}

static VERIFIED: std::sync::LazyLock<std::sync::Mutex<VerifiedGenerations>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(test)]
#[test]
fn proof_eviction_keeps_overlapping_generations_but_never_cross_pairs() {
    let mut grants = VerifiedGenerations::default();
    let key = |archive: Option<&str>| ("metadata".to_owned(), archive.map(String::from));
    grants.admit(vec![key(None), key(Some("one"))], 2);
    grants.admit(vec![key(None), key(Some("two"))], 2);
    grants.admit(vec![("other".into(), Some("three".into()))], 2);
    assert!(grants.live.contains_key(&key(None)));
    assert!(grants.live.contains_key(&key(Some("two"))));
    assert!(!grants.live.contains_key(&key(Some("one"))));
    assert!(!grants.live.contains_key(&key(Some("three"))));
    grants.admit(vec![("new".into(), None)], 2);
    assert!(!grants.live.contains_key(&key(None)));
    assert!(!grants.live.contains_key(&key(Some("two"))));
}

fn require_verified(import: &imports::Import, archive: Option<&[u8]>) -> Result<VerifiedInput, String> {
    let metadata = import.embedded_archive.as_ref().map_or_else(
        || hash(&import.metadata), |embedded| hash(embedded),
    );
    let archive = archive.map(hash);
    let identity = (metadata, archive);
    if !VERIFIED.lock().map_err(|_| "verification state unavailable")?.live.contains_key(&identity) {
        return Err(format!("verification requires a current proof of {} in this worker", import.facts.alias));
    }
    Ok(identity)
}

/// Reserve the requested evidence sink before changing any Cargo output.
/// A record describes the bytes prepared by this request, never a later
/// generation read back from a shared output pathname.
struct ProofRecord {
    file: fs::File,
    target: PathBuf,
    offset: u64,
    line: Vec<u8>,
}

impl ProofRecord {
    fn prepare<'a>(
        req: &'a driver::Request, proof: &driver::purity::Certificate,
        source_sha256: &str, modules: Option<&crate::diag::SourceMap>, inputs: &[VerifiedInput], digests: &[String],
        protected_paths: impl IntoIterator<Item = &'a Path>,
    ) -> Result<Option<Self>, String> {
        let Some((_, path)) = req.client.env.iter().flatten().find(|(k, _)| k == "LUSTR_PROOF_PATH")
            else { return Ok(None); };
        let path = Path::new(path);
        let failure = |e| format!("write verification record: {e}");
        let canonical = |p: &Path| -> Result<PathBuf, String> {
            let name = p.file_name().ok_or("missing verification filename")?;
            let parent = p.parent().filter(|v| !v.as_os_str().is_empty()).unwrap_or(Path::new("."));
            Ok(parent.canonicalize().map_err(failure)?.join(name))
        };
        let target = canonical(path)?;
        let previous = match fs::symlink_metadata(&target) {
            Ok(m) if m.is_file() => Some((m.dev(), m.ino())),
            Ok(_) => return Err("verification record must be a regular file".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(failure(e)),
        };
        let key = req.session.library.as_ref().ok_or("verification requires artifact context")?;
        let externs = key.external.iter().map(|input| input.artifact.as_path())
            .chain(key.executable_dependencies.iter().flatten().flat_map(|input| {
                std::iter::once(input.metadata.artifact.as_path()).chain(input.archive.as_deref())
            }));
        for other in protected_paths.into_iter().chain([req.file.as_path()]).chain(externs) {
            if canonical(other)? == target || previous.is_some_and(|id|
                fs::metadata(other).is_ok_and(|m| (m.dev(), m.ino()) == id)) {
                return Err("verification record aliases a compiler input or output".into());
            }
        }
        let file = fs::OpenOptions::new().create(true).read(true).append(true).open(&target).map_err(failure)?;
        // Serialize from the tail check through the append. Releasing this
        // lock during publication could join a later record to a torn one.
        file.lock().map_err(failure)?;
        let offset = Self::current_length(&file, &target, previous)?;
        if offset != 0 {
            let mut tail = [0];
            file.read_exact_at(&mut tail, offset - 1).map_err(failure)?;
            if tail != [b'\n'] {
                return Err("incomplete verification record at end of proof log".into());
            }
        }
        let mut record = json!({
            "schema": "lustr-purity-v1", "crate": req.session.library.as_ref().unwrap().crate_name,
            "mode": if req.cmd == driver::Cmd::Check { "check" } else { "build" },
            "root_source_sha256": source_sha256,
            "dependencies": inputs.iter().map(|(metadata, archive)|
                json!({"metadata_input_sha256":metadata, "archive_sha256":archive})).collect::<Vec<_>>(),
            "functions": proof.functions, "blocks": proof.blocks, "checked": proof.checked,
            "scalar_inputs": { "local": proof.scalar_inputs.0, "imported": proof.scalar_inputs.1,
                               "evaluator_verified": false },
            "artifact_sha256": digests,
            "scope": "scalar-ir-total-pure", "backend_verified": false,
        });
        // v1 consumers must fail closed on mixed scalar and generic
        // certificates. The move witness is part of the admitted record.
        if !proof.transfers.is_empty() {
            record["schema"] = json!("lustr-purity-v2");
            record["scope"] = json!("scalar-ir-and-linear-transfers");
            record["linear_transfers"] = json!(proof.transfers.iter().map(|(name, arity, slots)|
                json!({"name":name, "inputs":arity, "moves":slots})).collect::<Vec<_>>());
        }
        // Bind the source snapshots actually checked, not a late reread of
        // whatever is on disk when a worker finishes linking.
        if let Some(modules) = modules.filter(|map| map.file_count() > 1) {
            let mut files = Vec::new();
            for index in 1..modules.file_count() {
                let file = crate::diag::FileId(index as u32);
                let path = Path::new(modules.path(file));
                if path.as_os_str().is_empty() { continue; }
                let text = modules.text(file).ok_or("missing verified module input")?;
                files.push(json!({"file":index, "path":path.strip_prefix(&key.working_directory).unwrap_or(path),
                    "sha256":hash(text.as_bytes())}));
            }
            record["module_sources"] = Value::Array(files);
        }
        let mut line = serde_json::to_vec(&record).map_err(|e| format!("encode verification record: {e}"))?;
        line.push(b'\n');
        Ok(Some(Self { file, target, offset, line }))
    }

    fn current_length(file: &fs::File, path: &Path, previous: Option<(u64, u64)>) -> Result<u64, String> {
        let failure = |e| format!("inspect verification record: {e}");
        let open = file.metadata().map_err(failure)?;
        let named = fs::symlink_metadata(path).map_err(failure)?;
        let id = (open.dev(), open.ino());
        if !open.is_file() || open.nlink() != 1 || id != (named.dev(), named.ino())
            || previous.is_some_and(|expected| id != expected) {
            return Err("verification record has multiple links or changed during preparation".into());
        }
        Ok(open.len())
    }

    fn commit(mut self) -> Result<(), String> {
        if Self::current_length(&self.file, &self.target, None)? != self.offset {
            return Err("verification record length changed during publication".into());
        }
        let failure = |e| format!("write verification record: {e}");
        self.file.write_all(&self.line).and_then(|()| self.file.sync_data()).map_err(failure)?;
        if self.offset == 0 {
            let parent = self.target.parent().ok_or("missing verification directory")?;
            fs::File::open(parent).and_then(|dir| dir.sync_all()).map_err(failure)?;
        }
        Ok(())
    }
}

fn hash(bytes:&[u8])->String {Sha256::digest(bytes).iter().map(|b|format!("{b:02x}")).collect()}
fn write_new(path:&Path,bytes:&[u8])->Result<(),String>{
    let mut file=fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e|format!("create {}: {e}",path.display()))?;
    file.write_all(bytes).map_err(|e|format!("write {}: {e}",path.display()))
}
#[derive(Clone,PartialEq,Eq)]
struct Stamp(u64,u64,u64,i64,i64,i64,i64);
fn stamp(path:&Path)->Result<Stamp,String>{
    let m=fs::symlink_metadata(path).map_err(|e|format!("metadata SDK input {}: {e}",path.display()))?;
    if !m.file_type().is_file(){return Err("metadata SDK input is not a regular file".into());}
    Ok(Stamp(m.dev(),m.ino(),m.len(),m.mtime(),m.mtime_nsec(),m.ctime(),m.ctime_nsec()))
}
struct Installed {
    root:PathBuf, sdk:Arc<metadata::Sdk>, inputs:Vec<(PathBuf,Stamp)>, tools:Value,
    standard: Option<Arc<metadata::Sdk>>,
    archive_inputs: Vec<ArchiveToolInput>,
    archive_verification: OnceLock<Result<(), String>>,
    metadata_reader: metadata_query::MetadataReader,
}

// Bound resident memory even for the 200 MiB LLVM library. Each byte must
// still match the receipt, including the end of the last partial buffer.
fn archive_input_matches(
    mut reader: impl std::io::Read,
    expected_size: u64,
    expected_hash: &str,
    buffer: &mut [u8],
) -> std::io::Result<bool> {
    if buffer.is_empty() {
        return Ok(false);
    }
    let mut remaining = expected_size;
    let mut digest = Sha256::new();
    while remaining != 0 {
        let len = remaining.min(buffer.len() as u64) as usize;
        reader.read_exact(&mut buffer[..len])?;
        digest.update(&buffer[..len]);
        remaining -= len as u64;
    }
    if reader.read(&mut buffer[..1])? != 0 {
        return Ok(false);
    }
    let actual: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(actual == expected_hash)
}

#[test]
fn archive_receipt_rejects_changes_truncation_and_extra_bytes() {
    let bytes = b"abcde";
    let expected = hash(bytes);
    let matches = |input: &[u8]| archive_input_matches(input, 5, &expected, &mut [0; 2]);
    assert!(matches(bytes).unwrap());
    assert!(!matches(b"abcdE").unwrap());
    assert!(!matches(b"abcdef").unwrap());
    assert_eq!(
        matches(b"abcd").unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

struct ArchiveToolInput {
    path: PathBuf,
    size: u64,
    sha256: String,
}

impl Installed {
    fn load()->Result<Arc<Self>,String>{
        let root=std::env::current_exe().map_err(|e|e.to_string())?.parent().and_then(Path::parent)
            .ok_or("installed compiler has no package root")?.canonicalize().map_err(|e|e.to_string())?;
        let receipt=root.join(protocol::library_contract::SDK_RECEIPT_PATH);
        let receipt_bytes=fs::read(&receipt).map_err(|e|e.to_string())?;
        if hash(&receipt_bytes)!=protocol::library_contract::SDK_RECEIPT {return Err("installed SDK receipt changed".into());}
        let facts:Value=serde_json::from_slice(&receipt_bytes).map_err(|e|e.to_string())?;
        let mut paths=vec![receipt];
        let test_runtime = root.join("lib/liblustr_test_runtime.a");
        if test_runtime.is_file() { paths.push(test_runtime); }
        for dep in facts["dependencies"].as_array().ok_or("SDK dependencies missing")? {
            for field in ["artifact","link_artifact"] {
                paths.push(root.join(dep[field]["path"].as_str().ok_or("SDK artifact path missing")?));
            }
        }
        let standard_receipt = root.join(lustr_metadata_sdk::STANDARD_RECEIPT_PATH);
        let standard = if standard_receipt.try_exists().map_err(|error| error.to_string())? {
            let before = stamp(&standard_receipt)?;
            let sdk = lustr_metadata_sdk::open_standard(&standard_receipt)?;
            if stamp(&standard_receipt)? != before {
                return Err("standard metadata SDK changed while loading".into());
            }
            paths.push(standard_receipt);
            Some(sdk)
        } else {
            None
        };
        let tool_path=root.join("lib/lustr-metadata/artifact-tools.json");
        let bytes=fs::read(&tool_path).map_err(|e|e.to_string())?;
        if bytes!=include_bytes!("../../../upstream/metadata-artifact-tools.json") {
            return Err("installed artifact tool declaration differs from compiler construction".into());
        }
        paths.push(tool_path);
        let manifest:Value=serde_json::from_slice(&bytes).map_err(|e|e.to_string())?;
        for field in ["tools","allowed_sdk_libraries"] {
            for record in manifest[field].as_array().ok_or("artifact tool closure absent")? {
                paths.push(root.join(record["path"].as_str().ok_or("artifact tool path absent")?));
            }
        }
        let inputs=paths.into_iter().map(|p|Ok((p.clone(),stamp(&p)?))).collect::<Result<Vec<_>,String>>()?;
        let sdk=Arc::new(lustr_metadata_sdk::open_bound(&inputs[0].0,&root,protocol::library_contract::SDK_RECEIPT)?);
        let standard = standard.map(|context| context.with_shared_core(&sdk).map(Arc::new)).transpose()?;
        let mut tools=Vec::new();
        let mut archive_inputs = Vec::new();
        for field in ["tools","allowed_sdk_libraries"] {
            for record in manifest[field].as_array().ok_or("artifact tool closure absent")? {
                let path=root.join(record["path"].as_str().ok_or("artifact tool path absent")?);
                let size = record["size"].as_u64().ok_or("artifact tool length absent")?;
                let sha256 = record["sha256"].as_str().ok_or("artifact tool digest absent")?;
                if field=="tools" {tools.push(json!({"path":path,"sha256":record["sha256"],"size":record["size"]}));}
                archive_inputs.push(ArchiveToolInput { path, size, sha256: sha256.into() });
            }
        }
        for (path,before) in &inputs {
            if stamp(path)?!=*before {return Err("metadata SDK changed during owner initialization".into());}
        }
        SDK_LOADS.fetch_add(1,Ordering::Relaxed);
        let metadata_reader = metadata_query::MetadataReader::new(&root);
        Ok(Arc::new(Self { root, sdk, standard, inputs, tools: json!(tools), archive_inputs,
            archive_verification: OnceLock::new(), metadata_reader }))
    }
    fn unchanged(&self)->Result<(),String>{
        for (path,loaded) in &self.inputs {
            if stamp(path)?!=*loaded {return Err(format!("loaded metadata SDK generation changed: {}",path.display()));}
        }
        Ok(())
    }

    fn verify_archive_tools(&self) -> Result<(), String> {
        self.archive_verification.get_or_init(|| {
            let mut buffer = vec![0; 128 * 1024];
            for tool in &self.archive_inputs {
                let matches = fs::File::open(&tool.path)
                    .and_then(|file| archive_input_matches(file, tool.size, &tool.sha256, &mut buffer))
                    .map_err(|error| format!("artifact tool closure {}: {error}", tool.path.display()))?;
                if !matches {
                    return Err("artifact tool closure differs from original exact bytes".into());
                }
            }
            self.unchanged()
        }).clone()
    }
}
pub(crate) struct Owner {
    installed:Arc<Installed>, artifacts:Service, identity:String,
    imported: Option<libraries::LibraryImports>,
    executable: Option<executable::ExecutableImports>,
    binary_output: Option<BinaryArtifact>,
}

struct BinaryArtifact {
    source: Arc<str>,
    debug: crate::protocol::library_contract::DebugOptions,
    module_sources: diag::SourceMap,
    environment: BTreeMap<String, Option<String>>,
    shown: Option<PathBuf>,
    mode: u32,
    bytes: Arc<[u8]>,
}
impl Owner {
    pub(crate) fn new(req:&driver::Request)->Result<Self,ImportFailure>{
        let _observation = metadata_query::observe(req);
        let key=req.session.library.as_ref().ok_or("library identity absent")?;
        if !driver::library::request_supported(req){return Err("public library request context is not represented".into());}
        let installed=INSTALLED.get_or_init(Installed::load).clone()?;
        installed.unchanged()?;
        let imported = if !key.external.is_empty() {
            if req.session.krate.manifest_path.is_none() && !key.standalone {
                return Err("extern metadata requires the actual Cargo unit".into());
            }
            Some(libraries::LibraryImports::open(&key.external, &installed, &key.search_paths, None)?)
        } else { None };
        let context=Context{crate_name:key.crate_name.clone(),metadata:key.metadata.clone(),extra_filename:key.extra_filename.clone(),
            source:key.source_path.clone(),cwd:key.working_directory.to_str().ok_or("library cwd is not Unicode")?.into(),
            profile:metadata::Profile{overflow_checks:req.session.profile.overflow_checks,
                debug_assertions:req.session.profile.debug_assertions,panic_abort:req.session.profile.panic_abort}};
        let artifacts=Service::new(installed.sdk.clone(),installed.root.clone(),context)?;
        let executable = if let Some(dependencies) = &key.executable_dependencies {
            if req.session.krate.manifest_path.is_none() && !key.standalone {
                return Err("Cargo executable artifacts require the selected unit".into());
            }
            Some(executable::ExecutableImports::open(dependencies, &key.search_paths, &installed,
                req.cmd != driver::Cmd::Check, req.session.profile.panic_abort, req.library_options.debug.native_rust(), &key.working_directory, None)?)
        } else { None };
        Ok(Self{installed,artifacts,identity:hash(req.session.describe().as_bytes()),imported,executable,binary_output:None})
    }

    pub(crate) fn import_is_current(&self, req: &driver::Request) -> bool {
        if let Some(executable) = &self.executable {
            // A client can reuse a worker previously used for compatibility
            // checks. Force fresh native admission for driver-derived inputs.
            if executable.requires_driver() && metadata_query::driver_disabled(req) {
                return false;
            }
            return req.session.library.as_ref().and_then(|key| key.executable_dependencies.as_ref())
                .is_some_and(|inputs| executable.unchanged(inputs, req.cmd != driver::Cmd::Check, req.library_options.debug.native_rust()));
        }
        req.session.library.as_ref().is_some_and(|key| match &self.imported {
            Some(imported) => imported.unchanged(&key.external),
            None => key.external.is_empty(),
        })
    }
    pub(crate) fn refresh_imports(&mut self, req: &driver::Request) -> Result<(), ImportFailure> {
        let _observation = metadata_query::observe(req);
        self.installed.unchanged()?;
        if self.import_is_current(req) {
            if let Some(group) = &mut self.imported { group.reused = group.direct; }
            if let Some(group) = &mut self.executable { group.mark_retained(); }
            return Ok(());
        }
        let key = req.session.library.as_ref().ok_or("library identity absent")?;
        // Validate the entire replacement before publishing any new facts.
        // A malformed or changing input leaves the previous owner and checked
        // generation intact, and fails this request without compiler retry.
        let imported = if key.external.is_empty() { None } else {
            Some(libraries::LibraryImports::open(&key.external, &self.installed, &key.search_paths, self.imported.as_ref())?)
        };
        let executable = key.executable_dependencies.as_ref()
            .map(|inputs| executable::ExecutableImports::open(inputs, &key.search_paths, &self.installed,
                req.cmd != driver::Cmd::Check, req.session.profile.panic_abort, req.library_options.debug.native_rust(), &key.working_directory, self.executable.as_ref()))
            .transpose()?;
        if imported.as_ref().is_some_and(|value| !value.unchanged(&key.external))
            || executable.as_ref().is_some_and(|value| !value.unchanged(key.executable_dependencies.as_ref().unwrap(), req.cmd != driver::Cmd::Check, req.library_options.debug.native_rust())) {
            return Err("extern inputs changed during generation refresh".into());
        }
        self.imported = imported;
        self.executable = executable;
        // The binary includes dependency code even when its own source and
        // semantic reads are unchanged. Relink on every validated input edit.
        self.binary_output = None;
        Ok(())
    }
    pub(crate) fn compile(&mut self,req:&driver::Request,session:&mut driver::Session)->driver::Response {
        let serial=REQUESTS.fetch_add(1,Ordering::Relaxed)+1;
        if self.executable.is_some() {
            return self.compile_executable(req, session, serial, None);
        }
        let mut verified_inputs = Vec::new();
        if req.library_options.verify_pure {
            session.caches.purity.certificate = None;
            for dep in self.imported.iter().flat_map(|group| &group.crates) {
                match require_verified(dep, None) {
                    Ok(input) => verified_inputs.push(input),
                    Err(reason) => return failed(req, &ImportFailure::Invalid(reason)),
                }
            }
        }
        self.artifacts.begin_request();
        session.configure_library_history(self.artifacts.policy());
        let report_root=req.client.env.as_ref().and_then(|env|env.iter().find(|(name,_)|name=="LUSTR_LIBRARY_REPORT_DIR").map(|(_,value)|PathBuf::from(value)));
        let key=req.session.library.as_ref().expect("library entry is typed");
        let observed=report_root.is_some();
        let step=report_root.as_ref().map_or_else(||session.obj_dir().join(format!("artifact-request-{serial}")),
            |root|root.join(format!("request-{}-{serial}",std::process::id())));
        let owner_start=observed.then(||OWNER_START.get_or_init(||fs::read_to_string("/proc/self/stat").ok().and_then(|s|s.rsplit_once(") ")
            .and_then(|(_,tail)|tail.split_whitespace().nth(19).map(str::to_owned)))).clone()).flatten();
        let profile=req.session.profile;
        let check = req.cmd == driver::Cmd::Check;
        let emits: &[&str] = match (key.standalone, check) {
            (true, true) => &["metadata"],
            (true, false) if req.library_options.metadata_sidecar => &["link", "metadata"],
            (true, false) => &["link"],
            (false, true) => &["dep-info", "metadata"],
            (false, false) => &["link", "metadata", "dep-info"],
        };
        let mut report=if observed {json!({"schema":"lustr-public-scalar-library-v1","owner_pid":std::process::id(),"owner_start":owner_start,
            "request_index":serial,"session_identity":self.identity,"native_context":req.session.describe(),
            "library_options":{"embed_metadata":req.library_options.embed_metadata,
                "force_warn_unused_crate_dependencies":req.library_options.force_warn_unused_crate_dependencies},
            "context":{"crate_name":key.crate_name,"metadata":key.metadata,"extra_filename":key.extra_filename,
                "source_path":key.source_path,"cwd":key.working_directory,"target":req.session.target_triple,"edition":"2024",
                "emits":if key.standalone || check { emits } else { &["dep-info", "metadata", "link"][..] },"sdk_receipt_sha256":key.sdk_receipt,
                "profile":{"panic_abort":profile.panic_abort,"overflow_checks":profile.overflow_checks,"debug_assertions":profile.debug_assertions},
            "cfg":key.cfg,"check_cfg":key.check_cfg,"search_dirs":key.search_paths},
            "source_path":req.file,"sdk_receipt_sha256":key.sdk_receipt,"status":3,"phase":"native-prepare",
            "artifact_tools":self.installed.tools,"commands":[],"objects":[],"outputs":[],"checked_definitions":[],"generated_definitions":[],
            "artifact_reused":false,"counts":{"checked_bodies":0,"generated_bodies":0,"compiled_objects":0,"reused_objects":0,
                "metadata_encodes":0,"archive_builds":0,"sdk_loads":SDK_LOADS.load(Ordering::Relaxed)},"timings_ns":{}})}
            else {json!({"phase":"native-prepare","commands":[],"objects":[],"counts":{"metadata_encodes":0,"archive_builds":0}})};
        let mut response=driver::Response::default();
        let mut dependency_lint_ready=false;
        let mut import_used = false;
        let mut unused_aliases: Option<Vec<String>> = None;
        let outcome=(||->Result<(),String>{
            if let Some(root)=&report_root {
                if !root.is_absolute() || !root.is_dir(){return Err("library report directory must be an existing absolute directory".into());}
            } else {fs::create_dir_all(session.obj_dir()).map_err(|e|e.to_string())?;}
            fs::create_dir(&step).map_err(|e|format!("create library request scope: {e}"))?;
            // Rust's stable crate identity consumes this version. The actual
            // client environment is revalidated even for a retained no-op.
            if !version_supported(req) {
                response.code=4;
                response.stderr="error: RUSTC_FORCE_RUSTC_VERSION differs from pinned metadata context\n".into();
                report["phase"]=json!("request-context");return Ok(());
            }
            self.installed.unchanged()?;
            if !check {
                if self.imported.as_ref().is_some_and(|imported| !imported.has_direct_scalar_abi(cfg!(feature = "exclusive-native") || req.library_options.debug.native_rust())) {
                    response.code = 4;
                    response.stderr = "error: unrepresented linked integer ABI in Cargo extern metadata\n".into();
                    report["phase"] = json!("native-completion");
                    return Ok(());
                }
                self.installed.verify_archive_tools()?;
            }
            // Exactly one continuation; metadata consumes its completed snapshot.
            let native_start=observed.then(std::time::Instant::now);
            response = {
                let prepared = if let Some(imported) = &self.imported {
                    driver::prepare_library_import(req, session, imported, None)
                } else { driver::prepare(req, session) };
                match prepared {
                    driver::Preparation::Ready(prepared)=>prepared.emit(),
                    driver::Preparation::Complete(r)|driver::Preparation::Rejected(r)|driver::Preparation::Failed(r)|driver::Preparation::IntegrationIncomplete(r)=>r,
                }
            };
            if let Some(start)=native_start{report["timings_ns"]["native"]=json!(start.elapsed().as_nanos().min(u64::MAX as u128) as u64);}
            session.prune_library_history();
            let proof = if response.code == 0 && req.library_options.verify_pure {
                Some(session.caches.purity.certificate.take().ok_or("verification has no current proof")?)
            } else { None };

            let state=session.library_state().ok_or("library native state disappeared")?;
            dependency_lint_ready=state.dependency_lint_ready;
            import_used = state.extern_used_on_error;
            if !self.import_is_current(req) { return Err("extern metadata changed during library checking".into()); }
            if observed {
            report["generation"]=json!(state.generation);
            report["source_sha256"]=json!(hash(state.source.as_bytes()));
            report["counts"]["checked_bodies"]=json!(state.checked.len());
            report["counts"]["generated_bodies"]=json!(state.generated.len());
            report["counts"]["compiled_objects"]=json!(state.compiled_objects);
            report["counts"]["reused_objects"]=json!(state.reused_objects);
            let names=|ids:&Vec<crate::def::DiskDefId>|ids.iter().map(|id|json!({"name":state.function_name(*id),"native_id":[id.krate.0,id.hash.0]})).collect::<Vec<_>>();
            report["checked_definitions"]=json!(names(&state.checked));
            report["generated_definitions"]=json!(names(&state.generated));
            }
            if response.code!=0 {
                report["phase"]=json!(if response.code==4{"native-completion"}else if !state.generated.is_empty(){"native-emission"}else{"native-prepare"});
                return Ok(());
            }
            let artifact_start=observed.then(std::time::Instant::now);
            let verified_source = proof.as_ref().map(|_| hash(state.source.as_bytes()));
            let types = state.completed_types();
            let functions = state.completed_functions()
                .ok_or("native library returned no completed declarations")?;
            // A folded imported constant leaves no call or relocation.
            // Carry its checked dependency into linting and the metadata SDK.
            let used: std::collections::BTreeSet<_> = functions.iter().flat_map(|f| f.calls().iter().copied())
                .chain(state.definition_inputs()).map(|id| id.krate).chain(state.import_routes()).collect();
            let base = if state.standard {
                self.installed.standard.as_deref().ok_or("standard metadata SDK receipt is not installed")?
            } else { &self.installed.sdk };
            let mut context = None;
            let mut unused = Vec::new();
            for (i, dependency) in self.imported.iter().flat_map(|group| &group.crates).enumerate() {
                if used.contains(&dependency.facts.stable) {
                    context.get_or_insert_with(|| base.clone()).add_scalar_import(
                        dependency.scalar.as_deref().ok_or("library dependency has no checked scalar interface")?
                    ).ok_or("library dependency identity conflicts with the SDK")?;
                } else if self.imported.as_ref().is_some_and(|group| i < group.direct) {
                    unused.push(dependency.facts.alias.clone());
                }
            }
            import_used = context.is_some();
            unused_aliases = Some(unused);
            let metadata_context = context.as_ref().or(state.standard.then_some(base));
            let (linked, checked_metadata) = if check {
                (None, Some(self.artifacts.check_metadata(
                    state.generation, &state.source, functions, types, metadata_context,
                    &mut report,
                )?))
            } else {
                let snapshot = state.snapshot.clone().ok_or("native library returned no actual emission snapshot")?;
                (Some(self.artifacts.artifact_with_options(
                    &snapshot, &step, &mut report, observed, req.library_options.embed_metadata, metadata_context,
                )?), None)
            };
            let check_paths;
            let build_paths;
            let paths: &[PathBuf] = if key.standalone && !req.library_options.metadata_sidecar {
                std::slice::from_ref(&req.out)
            } else if check {
                check_paths = key.check_outputs(&req.out).ok_or("requested metadata output plan changed")?;
                &check_paths
            } else {
                build_paths = key.outputs(&req.out).ok_or("requested library output plan changed")?;
                &build_paths[..emits.len()]
            };
            if let Some(start)=artifact_start{report["timings_ns"]["artifact"]=json!(start.elapsed().as_nanos().min(u64::MAX as u128) as u64);}
            report["phase"]=json!("publication");
            let publication_start=observed.then(std::time::Instant::now);
            let modules = types.and_then(|t| t.modules()).map(|m| &m.sources);
            let mut inputs = vec![req.client.shown.as_deref().unwrap_or(&req.file).to_owned()];
            if let Some(map) = modules {
                for i in 1..map.file_count() {
                    let path = Path::new(map.path(crate::diag::FileId(i as u32)));
                    inputs.push(path.to_owned());
                }
            }
            let dep = if key.standalone {
                prepare_direct_outputs(req, paths, &inputs[1..])?;
                Vec::new()
            } else {
                let mut checksums = Checksums::new();
                if req.library_options.checksum_blake3 {
                    record_checksum(&mut checksums, &inputs[0], state.source.as_bytes());
                    if let Some(map) = modules {
                        for (i, path) in inputs.iter().enumerate().skip(1) {
                            let text = map.text(crate::diag::FileId(i as u32)).ok_or("missing module checksum input")?;
                            record_checksum(&mut checksums, path, text.as_bytes());
                        }
                    }
                }
                dep_info(paths, &inputs, &BTreeMap::new(), &checksums)?
            };
            let check_bytes;
            let build_bytes;
            let expected: &[&[u8]] = if let Some(metadata) = &checked_metadata {
                check_bytes = [dep.as_slice(), metadata.as_slice()];
                &check_bytes[usize::from(key.standalone)..]
            } else {
                let artifact = linked.as_ref().expect("successful library build has linked artifacts");
                let raw = artifact.files.get(&format!("{}.rmeta", key.crate_name)).ok_or("raw metadata is absent")?;
                build_bytes = [artifact.archive.as_slice(), raw.as_slice(), dep.as_slice()];
                &build_bytes[..emits.len()]
            };
            let evidence = if let Some(proof) = &proof {
                // Standalone link-only publication must not authorize raw
                // metadata which only existed inside the encoder.
                let published = if key.standalone { expected } else if check { &expected[1..] } else { &expected[..2] };
                let hashes = published.iter().map(|bytes| hash(bytes)).collect::<Vec<_>>();
                let record = ProofRecord::prepare(req, proof,
                    verified_source.as_deref().ok_or("missing verified library input")?,
                    modules, &verified_inputs, &hashes, paths.iter().chain(&inputs[1..]).map(PathBuf::as_path)
                        .chain(self.imported.iter().flat_map(|group| group.crates[group.direct..].iter())
                            .map(|item| Path::new(&item.artifact_identity))))?;
                Some((hashes, record))
            } else { None };
            // Always acquire the proof sink before the output directory.
            let directory = publication::OutputDirectory::lock(&req.out)
                .map_err(|e| format!("lock library outputs: {e}"))?;
            let matches = directory.matches(paths, expected, evidence.is_some())
                .map_err(|e| format!("validate existing library outputs: {e}"))?;
            report["output_reused"]=json!(matches);
            report["publication_count"]=json!(0);report["publication_state"]=json!("unchanged");
            if !matches {
                let parent=req.out.parent().ok_or("output parent absent")?;
                let staging=parent.join(format!(".lustr-library-{}-{serial}",std::process::id()));
                fs::create_dir(&staging).map_err(|e|format!("stage output set: {e}"))?;
                let publication=(||->Result<(),String>{
                    let staged=paths.iter().map(|p|staging.join(p.file_name().unwrap())).collect::<Vec<_>>();
                    for (path,bytes) in staged.iter().zip(expected){write_new(path,bytes)?;}
                    let transfer = |i: usize| (staged[i].as_path(), paths[i].as_path());
                    let published = match paths.len() {
                        1 => directory.replace_set(transfer(0), &[]),
                        2 if check => directory.replace(transfer(1), &[transfer(0)], req.library_options.verify_pure),
                        2 => directory.replace(transfer(0), &[transfer(1)], req.library_options.verify_pure),
                        _ => directory.replace(transfer(0), &[transfer(1), transfer(2)], req.library_options.verify_pure),
                    };
                    match published.map_err(|e|format!("replace library output set: {e}"))? {
                        publication::Replacement::Durable=>{
                            report["publication_count"]=json!(paths.len());report["publication_state"]=json!("durable");
                            if let Some(artifact) = &linked {
                                self.artifacts.published(artifact.clone());session.library_published();
                            }
                            // Retain the committed receipt before any fallible
                            // staging cleanup or observation can follow it.
                            if observed {report["committed_outputs"]=output_records(paths,expected,emits);}
                            Ok(())
                        },
                        publication::Replacement::Incomplete{replaced,error}=>{report["publication_state"]=json!("incomplete");report["publication_count"]=json!(replaced);Err(format!("library output replacement incomplete after {replaced} files: {error}"))},
                        publication::Replacement::DurabilityUnknown(error)=>{report["publication_state"]=json!("durability-unknown");report["publication_count"]=json!(paths.len());Err(format!("library output durability unconfirmed: {error}"))},
                    }
                })();
                let cleanup=fs::remove_dir_all(&staging).map_err(|e|format!("clean owned output staging: {e}"));
                publication?;cleanup?;
            }
            if matches && let Some(artifact) = &linked {
                self.artifacts.published(artifact.clone());session.library_published();
            }
            if let Some((hashes, record)) = evidence {
                // A failed evidence write must never grant import authority.
                if let Some(record) = record { record.commit()?; }
                let metadata = if check { Some(hashes[0].clone()) } else { hashes.get(1).cloned() };
                let archive = (!check).then(|| hashes[0].clone());
                let mut grants = Vec::with_capacity(4);
                if let Some(metadata) = metadata {
                    grants.push((metadata.clone(), None));
                    if archive.is_some() { grants.push((metadata, archive.clone())); }
                }
                if let Some(archive) = archive && req.library_options.embed_metadata != Some(false) {
                    grants.push((archive.clone(), None));
                    grants.push((archive.clone(), Some(archive)));
                }
                VERIFIED.lock().map_err(|_| "verification state unavailable")?.admit(grants, 4096);
            }
            if observed {report["outputs"]=output_records(paths,expected,emits);}
            if let Some(start)=publication_start{report["timings_ns"]["publication"]=json!(start.elapsed().as_nanos().min(u64::MAX as u128) as u64);}
            if req.json {
                for (path,emit) in paths.iter().zip(emits) {
                    response.stderr.push_str(&json!({"$message_type":"artifact","artifact":path,"emit":emit}).to_string());
                    response.stderr.push('\n');
                }
            }
            report["phase"]=json!("complete");
            Ok(())
        })();
        if let Err(error)=outcome {
            response.code=3;
            response.stderr.push_str(&format!("error: {error}\n"));
            report["error"]=json!(error);
        }
        normalize_failure(req,&mut response);
        if dependency_lint_ready && req.json && req.library_options.force_warn_unused_crate_dependencies
            && (self.imported.is_none() || response.code == 0 || import_used) {
            // Completed scalar bodies expose every reference to an admitted
            // dependency as an actual checked call edge.
            let unused = unused_aliases.unwrap_or_else(|| self.imported.iter().flat_map(|group| group.direct_crates())
                .filter(|_| !import_used).map(|imported| imported.facts.alias.clone()).collect());
            let lint=json!({"$message_type":"unused_extern","lint_level":"force-warn","unused_extern_names":unused});
            response.stderr.insert_str(0,&format!("{lint}\n"));
        }
        if observed {
            let policy=self.artifacts.policy();
            let native=session.library_state().map(|state|{
                let h=&state.history;
                json!({"active_objects":h.active_objects,"inactive_objects":h.inactive_objects,"inactive_object_bytes":h.inactive_object_bytes,
                    "active_definitions":h.active_definitions,"inactive_definitions":h.inactive_definitions,"inactive_definition_bytes":h.inactive_definition_bytes,
                    "evicted_object_serials":h.evicted_object_serials,"retired_definition_ids":h.retired_definition_ids.iter().map(|id|[id.krate.0,id.hash.0]).collect::<Vec<_>>()})
            });
            report["cache_history"]=json!({"policy":{"inactive_entries":policy.inactive_entries,"inactive_bytes":policy.inactive_bytes,
                "owner_start_bound":true,"scope":"each native-object, native-definition, and artifact cache"},"native":native,"artifacts":self.artifacts.history()});
        }
        report["status"]=json!(response.code);
        report["outcome"]=json!(if response.code==0{"emitted"}else if response.code==1{"rejected"}else if response.code==protocol::RUST_COMPLEMENT_REQUIRED{"requires-rust"}else if response.code==4{"integration-incomplete"}else{"failed"});
        report["native_diagnostics"]=json!(response.stderr);
        if observed && step.is_dir() {
            let evidence=(||->Result<(),String>{
                write_new(&step.join("native.stdout"),response.stdout.as_bytes())?;
                write_new(&step.join("native.stderr"),response.stderr.as_bytes())?;
                write_new(&step.join("report.json"),&serde_json::to_vec_pretty(&report).map_err(|e|e.to_string())?)
            })();
            if let Err(error)=evidence {response.code=3;response.stderr.push_str(&format!("error: public library observation failed: {error}\n"));normalize_failure(req,&mut response);}
        } else if step.is_dir() {
            if let Err(error)=fs::remove_dir_all(&step) {response.code=3;response.stderr.push_str(&format!("error: public library cleanup failed: {error}\n"));normalize_failure(req,&mut response);}
        }
        response
    }

    pub(crate) fn compile_stdin(req: &driver::Request, session: &mut driver::Session, source: driver::StdinSource) -> driver::Response {
        if req.session.library.as_ref().is_some_and(|key| !key.is_executable()) {
            return failed(req, &ImportFailure::Invalid("library metadata requires a file source".into()));
        }
        match Self::new(req) {
            Ok(mut owner) => owner.compile_executable(req, session, REQUESTS.fetch_add(1, Ordering::Relaxed) + 1, Some(source)),
            Err(error) => failed(req, &error),
        }
    }

    fn compile_executable(&mut self, req: &driver::Request, session: &mut driver::Session, serial: u64,
        stdin: Option<driver::StdinSource>,
    ) -> driver::Response {
        let result = (|| -> Result<driver::Response, String> {
            let executable = self.executable.as_ref().expect("the executable request has bound inputs");
            self.installed.unchanged()?;
            if !version_supported(req) { return Err("executable SDK version differs from the pinned context".into()); }
            let key = req.session.library.as_ref().ok_or("executable context absent")?;
            let check = req.cmd == driver::Cmd::Check;
            let verified_inputs = if req.library_options.verify_pure {
                session.caches.purity.certificate = None;
                executable.require_pure(!check)?
            } else { Vec::new() };
            let emit = if check { "metadata" } else if key.emit_object { "obj" } else { "link" };
            let (dependencies, output) = key.executable_outputs(&req.out, check).ok_or("executable output plan changed")?;
            let filename = output.file_name().ok_or("executable output filename absent")?;
            let parent = output.parent().ok_or("executable output parent absent")?;
            if key.standalone { prepare_direct_outputs(req, std::slice::from_ref(&output), &[])?; }
            let stage = parent.join(format!(".lustr-executable-{}-{serial}", std::process::id()));
            let staged_output = stage.join(filename);
            fs::create_dir(&stage).map_err(|error| format!("stage native executable: {error}"))?;
            let result = (|| -> Result<driver::Response, String> {
                let mut staged = req.clone();
                staged.out = staged_output;
                let mut verified_source = None;
                let mut verified_modules = None;
                let mut checked = 0;
                let mut reused = false;
                let mut source = None;
                let mut inputs = vec![req.client.shown.as_deref().unwrap_or(&req.file).to_owned()];
                let mut environment = BTreeMap::new();
                let mut checksums = Checksums::new();
                let mut unused = Vec::new();
                let mut response = {
                    let macro_request = executable.macro_request();
                    let preparation = driver::prepare_library_import(&staged, session, executable, stdin);
                    let ran_procedural_macro = macro_request.map(|request| request.finish())
                        .transpose().map_err(|error| error.to_string())?.unwrap_or(false);
                    let mut response = match preparation {
                        driver::Preparation::Ready(mut prepared) => {
                            if req.library_options.verify_pure {
                                verified_source = Some(hash(prepared.source().as_bytes()));
                                if prepared.source_map().file_count() > 1 {
                                    verified_modules = Some(prepared.source_map().clone());
                                }
                            }
                            let checksum = req.library_options.checksum_blake3;
                            if checksum { record_checksum(&mut checksums, &inputs[0], prepared.source().as_bytes()); }
                            let observed = prepared.executable_source_inputs(checksum.then_some(
                                |path: &Path, bytes: &[u8]| record_checksum(&mut checksums, path, bytes)
                            ))?;
                            inputs.extend(observed.files);
                            environment = observed.environment;
                            if req.json && req.library_options.force_warn_unused_crate_dependencies {
                                // No library dependency can be unused when Cargo supplied
                                // none. A block-local std import is still type checked.
                                // Macro dependencies have their own expansion use set.
                                let used = if executable.has_library_externs() {
                                    prepared.executable_extern_uses().ok_or("executable extern lint form is not represented")?
                                } else {
                                    Default::default()
                                };
                                unused = executable.unused_externs(&used);
                            }
                            checked = prepared.checked_functions().len();
                            if check {
                                prepared.emit()
                            } else if !observed.has_include && !executable.has_procedural_macros()
                                && let Some(cached) = &self.binary_output
                                && cached.source.as_ref() == prepared.source() && cached.shown == req.client.shown
                                && cached.debug == req.library_options.debug
                                && cached.module_sources.same_sources(prepared.source_map())
                                && cached.environment == environment {
                                write_new(&staged.out, &cached.bytes)?;
                                fs::set_permissions(&staged.out, fs::Permissions::from_mode(cached.mode)).map_err(|error|error.to_string())?;
                                prepared.retain_executable_ir();
                                reused = true;
                                driver::Response::default()
                            } else {
                                if !observed.has_include && !executable.has_procedural_macros() {
                                    source = Some((Arc::<str>::from(prepared.source()), prepared.source_map().clone()));
                                }
                                prepared.emit()
                            }
                        }
                        driver::Preparation::Complete(response) | driver::Preparation::Rejected(response)
                            | driver::Preparation::Failed(response) | driver::Preparation::IntegrationIncomplete(response) => response,
                    };
                    if response.code == protocol::RUST_COMPLEMENT_REQUIRED && ran_procedural_macro {
                        response.code = 4;
                        response.stderr.push_str("error: the Rust complement cannot resume this request after native procedural macro execution\n");
                    }
                    response
                };
                if response.code != 0 { return Ok(response); }
                let proof = if req.library_options.verify_pure {
                    Some(session.caches.purity.certificate.take().ok_or("verification has no current proof")?)
                } else { None };
                if !key.executable_dependencies.as_ref().is_some_and(|inputs| executable.unchanged(inputs, !check, req.library_options.debug.native_rust())) {
                    return Err("Cargo executable dependency changed during checking or linking".into());
                }
                // rustc emits a zero-byte metadata output for an executable.
                // Its dependencies carry the genuine library metadata.
                if check {
                    write_new(&staged.out, &[])?;
                }
                if key.emit_object {
                    // An executable renamed to .o must never escape the stage.
                    let mut elf = [0u8; 20];
                    let mut file = fs::File::open(&staged.out).map_err(|e| format!("open native object: {e}"))?;
                    std::io::Read::read_exact(&mut file, &mut elf).map_err(|e| format!("read native object: {e}"))?;
                    if &elf[..7] != b"\x7fELF\x02\x01\x01" || elf[16..20] != [1, 0, 62, 0] {
                        return Err("expected a relocatable x86-64 ELF object".into());
                    }
                }
                let completed = if let Some((source, module_sources)) = source {
                    let mode = fs::metadata(&staged.out).map_err(|error|error.to_string())?.mode() & 0o777;
                    let bytes = fs::read(&staged.out).map_err(|error|error.to_string())?.into();
                    Some(BinaryArtifact { source, debug: req.library_options.debug, module_sources, environment: environment.clone(), shown:req.client.shown.clone(), mode, bytes })
                } else { None };
                let evidence = if let Some(proof) = proof
                    && req.client.env.iter().flatten().any(|(k, _)| k == "LUSTR_PROOF_PATH") {
                    let digest = if let Some(artifact) = &completed {
                        hash(&artifact.bytes)
                    } else if reused {
                        hash(&self.binary_output.as_ref().ok_or("missing reused executable")?.bytes)
                    } else {
                        hash(&fs::read(&staged.out).map_err(|e| format!("read verified artifact: {e}"))?)
                    };
                    ProofRecord::prepare(req, &proof,
                        verified_source.as_deref().ok_or("missing verified executable input")?,
                        verified_modules.as_ref(), &verified_inputs, &[digest], dependencies.iter().chain([&output]).chain(inputs.iter().skip(1))
                            .map(PathBuf::as_path).chain(executable.indirect_paths()))?
                } else { None };
                let directory = publication::OutputDirectory::lock(&output)
                    .map_err(|e| format!("lock executable outputs: {e}"))?;
                let published = if let Some(dependencies) = &dependencies {
                    let dep = stage.join(key.dep_info_name());
                    write_new(&dep, &dep_info(&[dependencies.clone(), output.clone()], &inputs, &environment, &checksums)?)?;
                    directory.replace((&staged.out, &output), &[(&dep, dependencies)], req.library_options.verify_pure)
                } else {
                    directory.replace_set((&staged.out, &output), &[])
                };
                match published.map_err(|error| format!("replace native executable: {error}"))? {
                    publication::Replacement::Durable => {}
                    publication::Replacement::Incomplete { replaced, error } => return Err(format!("executable publication stopped after {replaced} files: {error}")),
                    publication::Replacement::DurabilityUnknown(error) => return Err(format!("executable publication durability unknown: {error}")),
                }
                if let Some(record) = evidence { record.commit()?; }
                let outputs = dependencies.iter().map(|path| (path, "dep-info")).chain([(&output, emit)]);
                if let Some(completed) = completed { self.binary_output = Some(completed); }
                if req.json {
                    if req.library_options.force_warn_unused_crate_dependencies {
                        response.stderr.push_str(&format!("{}\n", json!({"$message_type":"unused_extern",
                            "lint_level":"force-warn", "unused_extern_names":unused})));
                    }
                    for (artifact, emit) in outputs.clone() {
                        response.stderr.push_str(&format!("{}\n", json!({"$message_type":"artifact","artifact":artifact,"emit":emit})));
                    }
                }
                if let Some(root) = req.client.env.as_ref().and_then(|env|env.iter().find(|(name,_)|name=="LUSTR_LIBRARY_REPORT_DIR")) {
                    let root = Path::new(&root.1);
                    if !root.is_absolute() || !root.is_dir() { return Err("executable report directory must be an existing absolute directory".into()); }
                    let report = root.join(format!("executable-{}-{serial}", std::process::id()));
                    fs::create_dir(&report).map_err(|error| error.to_string())?;
                    write_new(&report.join("report.json"), &serde_json::to_vec_pretty(&json!({
                        "schema":"lustr-public-executable-v1", "owner_pid":std::process::id(), "status":0,
                        "source_path":req.file, "checked_bodies":checked, "artifact_reused":reused,
                        "edition":(key.edition as u16).to_string(),
                        "outputs":outputs.map(|(path, _)| path).collect::<Vec<_>>(), "emit":emit, "unused_extern_names":unused,
                    })).map_err(|error| error.to_string())?)?;
                }
                Ok(response)
            })();
            let cleanup = fs::remove_dir_all(&stage).map_err(|error| format!("clean executable staging: {error}"));
            let response = result?;
            cleanup?;
            Ok(response)
        })();
        let mut response = result.unwrap_or_else(|error| failed(req, &ImportFailure::Invalid(error)));
        normalize_failure(req, &mut response);
        response
    }
}
fn version_supported(req:&driver::Request)->bool {
    const VERSION:&str="1.102.0-nightly (5b7b37aef 2026-11-08)";
    match &req.client.env {
        Some(env)=>env.iter().filter(|(name,_)|name=="RUSTC_FORCE_RUSTC_VERSION").all(|(_,value)|value==VERSION),
        None=>std::env::var_os("RUSTC_FORCE_RUSTC_VERSION").is_none_or(|value|value==VERSION),
    }
}
fn prepare_direct_outputs(req: &driver::Request, paths: &[PathBuf], modules: &[PathBuf]) -> Result<(), String> {
    let key = req.session.library.as_ref().ok_or("missing direct artifact context")?;
    let parent = req.out.parent().ok_or("output directory absent")?;
    if req.library_options.create_out_dir {
        fs::create_dir_all(parent).map_err(|error| format!("create output directory: {error}"))?;
    }
    let inputs = std::iter::once(&req.file).chain(modules).chain(key.external.iter().map(|input| &input.artifact))
        .chain(key.executable_dependencies.iter().flatten().flat_map(|input| {
            std::iter::once(&input.metadata.artifact).chain(input.archive.iter())
        }));
    for path in paths {
        // Check before the exact-byte reuse fast path as well as replacement.
        let output = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Err("output is not a regular file".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("inspect output: {error}")),
        };
        if inputs.clone().filter_map(|input| fs::metadata(input).ok())
            .any(|input| (input.dev(), input.ino()) == (output.dev(), output.ino())) {
            return Err("output is also a compiler input".into());
        }
    }
    Ok(())
}

fn output_records(paths:&[PathBuf],expected:&[&[u8]],emits:&[&str])->Value{
    json!(paths.iter().zip(expected).zip(emits).map(|((path,bytes),emit)|
        json!({"path":path,"sha256":hash(bytes),"size":bytes.len(),"emit":emit})).collect::<Vec<_>>())
}
/// Original Rust 5b7b37 rustc_interface::passes::escape_dep_filename and
/// write_out_deps layout, applied to the actual completed source/output list.
// Derive dep-info from the sources the retained owner actually checked.
type Checksums = BTreeMap<PathBuf, (blake3::Hash, usize)>;

fn record_checksum(checksums: &mut Checksums, path: &Path, bytes: &[u8]) {
    checksums.insert(path.to_owned(), (blake3::hash(bytes), bytes.len()));
}

fn dep_info(outputs: &[PathBuf], sources: &[PathBuf], environment: &BTreeMap<String, Option<String>>,
            checksums: &Checksums) -> Result<Vec<u8>, String> {
    let escape = |path: &Path| {
        let path = path.to_str().ok_or("dep-info path is not Unicode")?;
        if path.contains(['\n', '\r', '\0']) {
            return Err("dep-info path normalization is unrepresented");
        }
        Ok(path.replace(' ', "\\ "))
    };
    let mut seen = std::collections::BTreeSet::new();
    let sources = sources.iter().filter(|source| seen.insert(*source))
        .map(|source| escape(source)).collect::<Result<Vec<_>, _>>()?;
    let dependencies = sources.join(" ");
    let mut text = String::new();
    for output in outputs {
        let output = output.to_str().ok_or("dep-info output is not Unicode")?;
        if output.contains(['\n', '\r', '\0']) {
            return Err("dep-info output normalization is unrepresented".into());
        }
        text.push_str(&format!("{output}: {dependencies}\n\n"));
    }
    for source in sources {
        text.push_str(&format!("{source}:\n"));
    }
    if !environment.is_empty() {
        let escape_env = |value: &str| value.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r");
        let mut escaped = Vec::with_capacity(environment.len());
        for (name, value) in environment {
            if name.contains(['=', '\0']) { return Err("unrepresented dep-info environment name".into()); }
            escaped.push((escape_env(name), value.as_deref().map(escape_env)));
        }
        escaped.sort_unstable();
        text.push('\n');
        for (name, value) in escaped {
            text.push_str("# env-dep:");
            text.push_str(&name);
            if let Some(value) = value {
                text.push('=');
                text.push_str(&value);
            }
            text.push('\n');
        }
    }
    for (path, (digest, len)) in checksums {
        text.push_str(&format!("# checksum:blake3={digest} file_len:{len} {}\n", escape(path)?));
    }
    Ok(text.into_bytes())
}
fn normalize_failure(req:&driver::Request,response:&mut driver::Response){
    if !req.json || response.code==0{return;}
    let mut diagnostics=String::new();
    for stream in [&response.stdout,&response.stderr] {
        for line in stream.lines() {
            if serde_json::from_str::<Value>(line).is_ok_and(|v|v["$message_type"]=="diagnostic") {
                diagnostics.push_str(line);diagnostics.push('\n');
            } else if !line.is_empty() {diagnostics.push_str(&diag::cargo_message(line));}
        }
    }
    response.stdout.clear();response.stderr=diagnostics;
}
pub(crate) fn failed(req:&driver::Request,error:&ImportFailure)->driver::Response {
    let code = match error {
        ImportFailure::Invalid(_) => 3,
        ImportFailure::RequiresRust(_) => protocol::RUST_COMPLEMENT_REQUIRED,
    };
    let mut response=driver::Response{code,stderr:format!("error: {}\n",error.message()),..Default::default()};
    normalize_failure(req,&mut response);response
}
