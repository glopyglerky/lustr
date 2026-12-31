//! Host-only loading of the construction-qualified SDK receipt.
//! The caller binds the receipt to the original construction output. This
//! adapter verifies both original metadata and link artifacts before returning
//! an immutable context to the core+alloc serializer. It invokes no compiler.
use lustr_metadata_encoder::{Sdk, SdkDependency};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

pub fn open(receipt: &Path, sysroot: &Path) -> Result<Sdk, String> {
    let bytes = fs::read(receipt).map_err(|e| format!("read metadata SDK receipt: {e}"))?;
    open_bytes(&bytes, sysroot, false)
}

/// Bind the same receipt bytes that supply the immutable SDK facts. A caller
/// must not verify a path and then let the loader read a different generation.
pub fn open_bound(receipt: &Path, sysroot: &Path, expected_sha256: &str) -> Result<Sdk, String> {
    let expected = hex::<32>(expected_sha256)?;
    let bytes = fs::read(receipt).map_err(|e| format!("read metadata SDK receipt: {e}"))?;
    if <[u8; 32]>::from(Sha256::digest(&bytes)) != expected {
        return Err("SDK construction receipt differs from its reviewed exact identity".into());
    }
    open_bytes(&bytes, sysroot, true)
}

pub const STANDARD_RECEIPT_PATH: &str = "lib/lustr-metadata/standard-sdk-receipt.json";

/// The constructor authenticates the SDK archives before installing these
/// passive facts. A scalar std-root archive needs no SDK code to be emitted
/// by the native compiler.
pub fn open_standard(receipt: &Path) -> Result<Sdk, String> {
    let bytes = fs::read(receipt).map_err(|error| format!("read standard metadata SDK receipt: {error}"))?;
    if bytes != include_bytes!("../../../docs/compiler-set/evidence/metadata-sdk-receipt-20261120/standard-receipt.json") {
        return Err("standard metadata SDK receipt differs from its pinned bytes".into());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| format!("decode standard metadata SDK receipt: {error}"))?;
    if string(&value, "schema")? != "lustr-native-standard-metadata-sdk-v1"
        || string(&value, "rust_revision")? != lustr_metadata_encoder::RUST_REVISION
        || string(&value, "target")? != lustr_metadata_encoder::TARGET
        || value.get("metadata_version").and_then(Value::as_u64) != Some(12)
    {
        return Err("standard metadata SDK identity differs from the pinned compiler".into());
    }
    let rows = value["dependencies"].as_array().ok_or("standard metadata SDK dependencies missing")?;
    let dependencies = rows.iter().enumerate().map(|(index, row)| {
        if row["crate_num"].as_u64() != Some((index + 1) as u64) || !row["host_hash_le_hex"].is_null() {
            return Err("unexpected standard dependency ordinal or host hash".into());
        }
        let kind = match (string(row, "kind")?, row["kind_ordinal"].as_u64()) {
            ("Unconditional", Some(2)) => 2,
            ("Conditional", Some(1)) => 1,
            _ => return Err("unexpected standard dependency kind".into()),
        };
        Ok(SdkDependency {
            name: string(row, "name")?.to_owned(),
            hash: hex::<16>(string(row, "svh_le_hex")?)?,
            host_hash: None,
            kind,
            is_private: row["is_private"].as_bool().ok_or("standard dependency privacy missing")?,
            extra_filename: string(row, "extra_filename")?.to_owned(),
        })
    }).collect::<Result<Vec<_>, String>>()?;
    Sdk::from_standard_facts(string(&value, "cfg_version")?.into(), dependencies, Sha256::digest(&bytes).into())
}

fn open_bytes(bytes: &[u8], sysroot: &Path, pinned: bool) -> Result<Sdk, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| format!("decode metadata SDK receipt: {e}"))?;
    let target = lustr_metadata_encoder::MetadataTarget::from_triple(string(&value, "target")?)
        .ok_or("metadata SDK target has no represented adapter")?;
    if string(&value, "schema")? != "lustr-native-metadata-sdk-v1"
        || string(&value, "rust_revision")? != lustr_metadata_encoder::RUST_REVISION
        || value.get("metadata_version").and_then(Value::as_u64) != Some(12)
    {
        return Err("metadata SDK receipt identity differs from the declared source/target/schema".into());
    }
    let cfg_version = string(&value, "cfg_version")?.to_owned();
    if cfg_version != "1.102.0-nightly (5b7b37aef 2026-11-08)" {
        return Err("invalid metadata SDK version".into());
    }
    let sysroot = fs::canonicalize(sysroot).map_err(|e| format!("resolve metadata SDK root: {e}"))?;
    let records = value.get("dependencies").and_then(Value::as_array).ok_or("metadata SDK dependencies are absent")?;
    // This is the original fixed no_std construction reference's actual
    // closure and order. A missing builtins dependency is not an empty
    // environment, and a wider receipt is not silently flattened.
    let expected = [("core", false), ("compiler_builtins", true)];
    if records.len() != expected.len() {
        return Err("metadata SDK dependency closure is not the qualified core/builtins pair".into());
    }
    let mut dependencies = Vec::new();
    let mut core_metadata = None;
    for (index, dep) in records.iter().enumerate() {
        if dep.get("crate_num").and_then(Value::as_u64) != Some((index + 1) as u64) {
            return Err("metadata SDK dependency numbering is not complete and ordered".into());
        }
        let name = string(dep, "name")?.to_owned();
        if name != expected[index].0 {
            return Err("metadata SDK dependency order/name differs from the original construction context".into());
        }
        let kind = dep.get("kind_ordinal").and_then(Value::as_u64).ok_or("metadata SDK dependency kind is absent")?;
        if kind != 2 || string(dep, "kind")? != "Unconditional" {
            return Err("metadata SDK dependency is not the qualified unconditional dependency".into());
        }
        let hash = hex::<16>(string(dep, "svh_le_hex")?)?;
        let host_hash = match dep.get("host_hash_le_hex") {
            Some(Value::Null) => None,
            _ => return Err("metadata SDK host hash differs from the qualified context".into()),
        };
        let is_private = dep.get("is_private").and_then(Value::as_bool).ok_or("metadata SDK privacy fact is absent")?;
        if is_private != expected[index].1 {
            return Err("metadata SDK dependency privacy differs from the original construction context".into());
        }
        let extra_filename = string(dep, "extra_filename")?.to_owned();
        if extra_filename.len() != 17
            || !extra_filename.starts_with('-')
            || !extra_filename.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        {
            return Err("metadata SDK extra filename is malformed".into());
        }
        let keep = match (name.as_str(), pinned) {
            ("core", true) => Keep::Windows,
            ("core", false) => Keep::Whole,
            _ => Keep::Header,
        };
        let metadata = read_artifact(dep, "artifact", &sysroot, target, &name, &extra_filename, "rmeta", keep)?;
        let artifact = &metadata.head;
        let link_artifact = read_artifact(dep, "link_artifact", &sysroot, target, &name, &extra_filename, "rlib", Keep::Header)?;
        if !link_artifact.head.starts_with(b"!<arch>\n") {
            return Err("metadata SDK link artifact is not its original archive".into());
        }
        // Original metadata v12 places the semantic hash after its two
        // fixed-width root positions. Bind the supplied hash to actual
        // metadata bytes, rather than trusting an edited JSON hash field.
        if artifact.len() < 40 || &artifact[..8] != b"rust\0\0\0\x0c" || artifact[24..40] != hash {
            return Err("metadata SDK metadata header/version/hash differs from its receipt".into());
        }
        let root = u64::from_le_bytes(artifact[8..16].try_into().unwrap());
        let unhashed = u64::from_le_bytes(artifact[16..24].try_into().unwrap());
        if root < 40 || root >= unhashed || unhashed >= metadata.len as u64 {
            return Err("metadata SDK metadata root positions are invalid".into());
        }
        if name == "core" {
            core_metadata = Some(metadata);
        }
        dependencies.push(SdkDependency { name, hash, host_hash, kind: kind as u8, is_private, extra_filename });
    }
    let sdk = Sdk::from_target_facts(target, cfg_version, dependencies, Sha256::digest(bytes).into())?;
    let core = core_metadata.ok_or("verified core metadata is missing")?;
    if pinned {
        sdk.with_core_windows(&core.head, &core.tail, core.len)
    } else {
        sdk.with_core_metadata_checked(&core.head)
    }
}

enum Keep { Header, Windows, Whole }
struct Artifact {
    head: Vec<u8>,
    tail: Vec<u8>,
    len: usize,
}

/// Hash the exact stream that supplies the decoder. In the installed v12
/// SDK, the header and lang items fit in the first block and the root in
/// the last. Never reopen a path after authenticating its contents.
fn authenticate(mut file: impl Read, size: usize, expected: [u8; 32], keep: Keep) -> Result<Artifact, String> {
    const BLOCK: usize = 64 * 1024;
    let head_len = match keep {
        Keep::Header => size.min(40),
        Keep::Windows => size.min(BLOCK),
        Keep::Whole => size,
    };
    let tail_start = if matches!(keep, Keep::Windows) { size.saturating_sub(BLOCK) } else { size };
    let mut head = Vec::with_capacity(head_len.min(BLOCK));
    let mut tail = Vec::with_capacity(size - tail_start);
    let mut scratch = vec![0; BLOCK];
    let mut hash = Sha256::new();
    let mut len = 0usize;
    let changed = "metadata SDK artifact differs from its construction receipt";
    loop {
        let n = match file.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("read metadata SDK artifact: {e}")),
        };
        if n > size - len { return Err(changed.into()); }
        let chunk = &scratch[..n];
        hash.update(chunk);
        head.extend_from_slice(&chunk[..n.min(head_len.saturating_sub(len))]);
        tail.extend_from_slice(&chunk[n.min(tail_start.saturating_sub(len))..]);
        len += n;
    }
    if len != size || <[u8; 32]>::from(hash.finalize()) != expected { return Err(changed.into()); }
    Ok(Artifact { head, tail, len })
}

fn read_artifact(dep: &Value, field: &str, sysroot: &Path, target: lustr_metadata_encoder::MetadataTarget, name: &str, suffix: &str, extension: &str, keep: Keep) -> Result<Artifact, String> {
    let artifact = dep.get(field).ok_or_else(|| format!("metadata SDK dependency {field} is absent"))?;
    let relative = Path::new(string(artifact, "path")?);
    let expected = format!("lib/rustlib/{}/lib/lib{name}{suffix}.{extension}", target.triple());
    if relative != Path::new(&expected) || relative.is_absolute() || relative.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("metadata SDK artifact path does not identify the declared dependency below its root".into());
    }
    let path = fs::canonicalize(sysroot.join(relative)).map_err(|e| format!("resolve metadata SDK artifact: {e}"))?;
    if !path.starts_with(sysroot) {
        return Err("metadata SDK artifact escapes its root".into());
    }
    let size = artifact.get("size").and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok())
        .ok_or("metadata SDK artifact size is absent or malformed")?;
    let file = fs::File::open(&path).map_err(|e| format!("open metadata SDK artifact: {e}"))?;
    authenticate(file, size, hex::<32>(string(artifact, "sha256")?)?, keep)
}

fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value.get(field).and_then(Value::as_str).ok_or_else(|| format!("metadata SDK field {field} is absent"))
}

fn hex<const N: usize>(value: &str) -> Result<[u8; N], String> {
    if value.len() != 2 * N || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("metadata SDK hash has invalid length or bytes".into());
    }
    let mut result = [0; N];
    for (out, pair) in result.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        let decode = |v: u8| if v.is_ascii_digit() { v - b'0' } else { v.to_ascii_lowercase() - b'a' + 10 };
        *out = decode(pair[0]) * 16 + decode(pair[1]);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fragmented<'a> {
        bytes: &'a [u8],
        interrupted: bool,
    }

    impl Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            let n = buf.len().min(1973);
            self.bytes.read(&mut buf[..n])
        }
    }

    #[test]
    fn authenticated_windows_keep_exact_absolute_byte_ranges() {
        for len in [0usize, 1, 40, 65535, 65536, 65537, 131072, 262149] {
            let bytes = (0..len).map(|i| (i % 251) as u8).collect::<Vec<_>>();
            let digest = Sha256::digest(&bytes).into();
            let read = |keep| authenticate(Fragmented { bytes: &bytes, interrupted: false }, len, digest, keep).unwrap();
            let parts = read(Keep::Windows);
            assert_eq!(parts.len, len);
            assert_eq!(parts.head, bytes[..len.min(65536)]);
            assert_eq!(parts.tail, bytes[len.saturating_sub(65536)..]);
            assert_eq!(read(Keep::Whole).head, bytes);
            assert_eq!(read(Keep::Header).head, bytes[..len.min(40)]);
        }
    }

    #[test]
    fn rejects_unretained_mutation_and_size_mismatch() {
        let mut bytes = vec![42; 196608];
        let digest = Sha256::digest(&bytes).into();
        for keep in [Keep::Windows, Keep::Header, Keep::Whole] {
            assert!(authenticate(&bytes[..], bytes.len() - 1, digest, keep).is_err());
        }
        assert!(authenticate(&bytes[..], bytes.len() + 1, digest, Keep::Windows).is_err());
        bytes[95000] ^= 1;
        assert!(authenticate(&bytes[..], bytes.len(), digest, Keep::Windows).is_err());
    }
}
