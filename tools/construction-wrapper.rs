//! Explicit identity for a construction-time compiler admission wrapper.
//! The inherited path alone is never authority to override the compiler.
use std::{ffi::OsString, path::PathBuf, process::Command};

pub struct Wrapper {
    pub path: PathBuf,
    pub digest: String,
}

impl Wrapper {
    pub fn declared(path: Option<OsString>, digest: OsString) -> Result<Self, String> {
        let digest = digest.into_string().map_err(|_| "compiler wrapper digest is not UTF-8")?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err("compiler wrapper requires an exact lowercase SHA256".into());
        }
        let path = PathBuf::from(path.filter(|p| !p.is_empty()).ok_or("declared compiler wrapper is absent")?);
        if !path.is_absolute() || path.canonicalize().map_err(|e| e.to_string())? != path {
            return Err("compiler wrapper must have its canonical absolute path".into());
        }
        let result = Self { path, digest };
        result.verify()?;
        Ok(result)
    }

    pub fn verify(&self) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o022 != 0
            || metadata.permissions().mode() & 0o111 == 0
            || self.path.canonicalize().map_err(|e| e.to_string())? != self.path
            || crate::host_sdk::sha256(&self.path)? != self.digest
        {
            return Err("compiler wrapper differs from its explicit executable identity".into());
        }
        Ok(())
    }

    pub fn command(&self, original: &Command) -> Command {
        let mut command = Command::new(&self.path);
        command.arg(original.get_program()).args(original.get_args());
        if let Some(directory) = original.get_current_dir() { command.current_dir(directory); }
        for (name, value) in original.get_envs() {
            if let Some(value) = value { command.env(name, value); } else { command.env_remove(name); }
        }
        command
    }
}
