//! Distinguish pre-publication failure from a published artifact whose final
//! directory durability could not be confirmed. Never replay an unknown effect.
use std::{fs,io,path::Path};

pub(crate) enum Publication { Durable, DurabilityUnknown(io::Error) }

pub(crate) fn publish(source:&Path,output:&Path)->io::Result<Publication>{
    publish_with_sync(source,output,|parent|parent.sync_all())
}

fn publish_with_sync(source:&Path,output:&Path,sync:impl FnOnce(&fs::File)->io::Result<()>)->io::Result<Publication>{
    let parent=output.parent().ok_or_else(||io::Error::other("object output parent required"))?;
    let directory=fs::File::open(parent)?;
    fs::File::open(source)?.sync_all()?;
    // Both names are in the caller's selected filesystem. hard_link creates
    // the complete artifact atomically and refuses an existing destination.
    fs::hard_link(source,output)?;
    Ok(match sync(&directory){Ok(())=>Publication::Durable,Err(e)=>Publication::DurabilityUnknown(e)})
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn post_publication_sync_failure_keeps_complete_object_and_reports_unknown(){
        let root=std::env::temp_dir().join(format!("lustr-publish-test-{}",std::process::id()));fs::create_dir(&root).unwrap();
        let source=root.join("source.o");let output=root.join("output.o");fs::write(&source,b"complete native object").unwrap();
        let result=publish_with_sync(&source,&output,|_|Err(io::Error::from_raw_os_error(5))).unwrap();
        assert!(matches!(result,Publication::DurabilityUnknown(_)));assert_eq!(fs::read(&output).unwrap(),b"complete native object");
        assert_eq!(publish(&source,&output).err().unwrap().kind(),io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(),b"complete native object");fs::remove_dir_all(root).unwrap();
    }
}


/// Replacement is distinct from publish-once. All staging bytes are complete
/// and synced before the first replacement. A file set has no atomic multi-name
/// rename primitive: any partial effect or unknown durability is terminal and
/// identifies how many complete files were installed. Callers commit the link
/// archive last and report success only after the whole set is durable.
pub(crate) enum Replacement {
    Durable,
    Incomplete { replaced:usize, error:io::Error },
    DurabilityUnknown(io::Error),
}
#[path = "publication_order.rs"]
mod order;

type Transfer<'a> = (&'a Path, &'a Path);

/// Hold the same lock from the existing-generation comparison through
/// replacement, proof logging and admission. Multiple names are still
/// visible independently to readers that do not take the lock.
pub(crate) struct OutputDirectory<'a> {
    parent: &'a Path,
    file: fs::File,
}

impl<'a> OutputDirectory<'a> {
    pub(crate) fn lock(output: &'a Path) -> io::Result<Self> {
        let parent = output.parent().ok_or_else(|| io::Error::other("output parent required"))?;
        let file = fs::File::open(parent)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        file.lock()?;
        Ok(Self { parent, file })
    }

    /// Compare bounded chunks without allocating a second archive. Only
    /// regular files qualify, including when a symlink points to equal bytes.
    pub(crate) fn matches(&self, paths: &[std::path::PathBuf], expected: &[&[u8]], durable: bool) -> io::Result<bool> {
        use std::{io::Read, os::unix::fs::MetadataExt};
        if paths.len() != expected.len() || paths.is_empty() {
            return Err(io::Error::other("output set and expected bytes differ"));
        }
        let mut buffer = Vec::new();
        for (i, (path, bytes)) in paths.iter().zip(expected).enumerate() {
            if path.parent() != Some(self.parent) || paths[..i].contains(path) {
                return Err(io::Error::other("invalid output set"));
            }
            let before = match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_file() => meta,
                Ok(_) => return Err(io::Error::other("output is not a regular file")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if before.len() != bytes.len() as u64 { return Ok(false); }
            let mut file = fs::File::open(path)?;
            let identity = |m: &fs::Metadata| (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec());
            if identity(&file.metadata()?) != identity(&before) {
                return Err(io::Error::other("output changed while opening"));
            }
            for chunk in bytes.chunks(64 * 1024) {
                if buffer.len() < chunk.len() { buffer.resize(chunk.len(), 0); }
                let probe = &mut buffer[..chunk.len()];
                file.read_exact(probe)?;
                if probe != chunk { return Ok(false); }
            }
            if durable { file.sync_all()?; }
            if identity(&fs::symlink_metadata(path)?) != identity(&before) {
                return Err(io::Error::other("output changed during comparison"));
            }
        }
        // Matching bytes may have survived an interrupted prior publication.
        // Confirm durability again before granting proof authority.
        if durable { self.file.sync_all()?; }
        Ok(true)
    }

    pub(crate) fn replace_set(&self, primary: Transfer<'_>, sidecars: &[Transfer<'_>]) -> io::Result<Replacement> {
        self.replace(primary, sidecars, false)
    }

    /// A failed verified batch must never authorize its partial sidecars.
    /// Keep the previous names in the caller's private staging directory
    /// until the primary is installed. Ordinary builds pay no backup cost.
    pub(crate) fn replace(&self, primary: Transfer<'_>, sidecars: &[Transfer<'_>], verified: bool)
        -> io::Result<Replacement>
    {
        if primary.1.parent() != Some(self.parent) {
            return Err(io::Error::other("replacement outside the locked output directory"));
        }
        // A duplicated descriptor refers to the same locked open file
        // description. The caller retains its handle through publication.
        let batch = Prepared::prepare_in(primary, sidecars, self.file.try_clone()?)?;
        if verified && !sidecars.is_empty() {
            batch.commit_guarded(|from, to| fs::rename(from, to), fs::File::sync_all)
        } else {
            batch.commit(|from, to| fs::rename(from, to), fs::File::sync_all)
        }
    }
}

/// Only a preflighted batch can drive renames. The private, non-Clone
/// token owns its directory handle and is consumed by one attempt.
struct Prepared<'a> {
    primary: Transfer<'a>,
    sidecars: &'a [Transfer<'a>],
    directory: fs::File,
}

impl<'a> Prepared<'a> {
    #[cfg(test)]
    fn prepare(primary: Transfer<'a>, sidecars: &'a [Transfer<'a>]) -> io::Result<Self> {
        let directory = OutputDirectory::lock(primary.1)?;
        Self::prepare_in(primary, sidecars, directory.file)
    }

    fn prepare_in(primary: Transfer<'a>, sidecars: &'a [Transfer<'a>], directory: fs::File) -> io::Result<Self> {
        let parent = primary.1.parent().ok_or_else(|| io::Error::other("output parent required"))?;
        let mut staged_dir = None;
        for (i, &(source, output)) in sidecars.iter().chain([&primary]).enumerate() {
            let stage = source.parent().ok_or_else(|| io::Error::other("staging directory required"))?;
            if output.parent() != Some(parent) || stage.parent() != Some(parent) ||
                source.file_name().is_none() || output.file_name().is_none() {
                return Err(io::Error::other("replacement staging must share the selected output filesystem"));
            }
            if sidecars[..i].iter().any(|&(s, o)| s == source || o == output) {
                return Err(io::Error::other("duplicate replacement source or destination"));
            }
            if staged_dir != Some(stage) {
                if !fs::symlink_metadata(stage)?.file_type().is_dir() {
                    return Err(io::Error::other("staging path is not a directory"));
                }
                staged_dir = Some(stage);
            }
            match fs::symlink_metadata(output) {
                Ok(meta) if !meta.file_type().is_file() => return Err(io::Error::other("output is not a regular file")),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            if !fs::symlink_metadata(source)?.file_type().is_file() {
                return Err(io::Error::other("staged output is not a regular file"));
            }
            fs::File::open(source)?.sync_all()?;
        }
        Ok(Self { primary, sidecars, directory })
    }

    /// The forward state machine still stops on the first failure. Only a
    /// definite failed rename permits restoration. Never undo or replay a
    /// batch after installing the primary, including on a final sync error.
    fn commit_guarded(self, rename: impl FnMut(&Path, &Path) -> io::Result<()>,
                      sync: impl Fn(&fs::File) -> io::Result<()>) -> io::Result<Replacement> {
        use std::os::unix::fs::MetadataExt;
        let mut saved = Vec::with_capacity(self.sidecars.len());
        for (i, &(source, path)) in self.sidecars.iter().enumerate() {
            // Holding the new inode open rules out reuse if a different
            // writer replaces a destination before recovery. Hard links keep
            // old metadata alive without copying its contents.
            let staged = fs::File::open(source)?;
            let backup = source.with_file_name(format!(".lustr-previous-{i}"));
            let previous = match fs::hard_link(path, &backup) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&backup)?;
                    let new = staged.metadata()?;
                    if !meta.is_file() || (meta.dev(), meta.ino()) == (new.dev(), new.ino()) {
                        return Err(io::Error::other("invalid previous sidecar identity"));
                    }
                    Some(backup)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // Do not mistake a missing staging directory for a
                    // missing destination.
                    if !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                        return Err(e);
                    }
                    None
                }
                Err(e) => return Err(e),
            };
            saved.push((path, staged, previous));
        }
        let directory = self.directory.try_clone()?;
        let outcome = self.commit(rename, &sync)?;
        let Replacement::Incomplete { replaced, error } = outcome else { return Ok(outcome); };
        let restore = || -> io::Result<()> {
            for (path, staged, previous) in saved[..replaced].iter().rev() {
                let current = fs::symlink_metadata(path)?;
                let new = staged.metadata()?;
                if !current.is_file() || (current.dev(), current.ino()) != (new.dev(), new.ino()) {
                    return Err(io::Error::other("sidecar changed before recovery"));
                }
                match previous {
                    Some(backup) => fs::rename(backup, path)?,
                    None => fs::remove_file(path)?,
                }
            }
            sync(&directory)
        };
        match restore() {
            Ok(()) => Err(io::Error::new(error.kind(), format!(
                "publication failed after {replaced} replacements, previous sidecars restored: {error}"))),
            Err(recovery) => Ok(Replacement::Incomplete { replaced, error: io::Error::other(format!(
                "{error}, recovery could not be confirmed: {recovery}")) }),
        }
    }

    fn commit(self, mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
              sync: impl Fn(&fs::File) -> io::Result<()>) -> io::Result<Replacement> {
        use order::{Decision, Step};
        let count = self.sidecars.len();
        let mut step = order::first(count);
        loop {
            let result = match step {
                Step::Sidecar(index) => {
                    let (from, to) = self.sidecars[index];
                    rename(from, to)
                }
                Step::Primary => rename(self.primary.0, self.primary.1),
                Step::Sync => sync(&self.directory),
            };
            match order::advance(count, step, result.is_ok()) {
                Decision::Continue(next) => step = next,
                Decision::Failed(0) => return Err(result.unwrap_err()),
                Decision::Failed(replaced) => return Ok(Replacement::Incomplete { replaced, error: result.unwrap_err() }),
                Decision::DurabilityUnknown => return Ok(Replacement::DurabilityUnknown(result.unwrap_err())),
                Decision::Durable => return Ok(Replacement::Durable),
                Decision::Invalid => return Err(io::Error::other("invalid publication state")),
            }
        }
    }
}

#[cfg(test)]
fn replace_set(primary: Transfer<'_>, sidecars: &[Transfer<'_>]) -> io::Result<Replacement> {
    OutputDirectory::lock(primary.1)?.replace_set(primary, sidecars)
}

#[cfg(test)]
mod replacement_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn reuse_requires_the_complete_regular_generation() {
        let root = std::env::temp_dir().join(format!("lustr-reuse-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let out = root.join("library.rlib");
        let meta = root.join("library.rmeta");
        let paths = [out.clone(), meta.clone()];
        let data = vec![7; 3 * 65536 + 9];
        let expected: &[&[u8]] = &[&data, b"metadata"];
        let directory = OutputDirectory::lock(&out).unwrap();
        assert!(!directory.matches(&paths, expected, true).unwrap());
        fs::write(&out, &data).unwrap();
        assert!(!directory.matches(&paths, expected, true).unwrap());
        fs::write(&meta, b"metadata").unwrap();
        assert!(directory.matches(&paths, expected, true).unwrap());
        for i in [0, 65535, 65536, data.len() - 1] {
            let mut changed = data.clone();
            changed[i] ^= 1;
            fs::write(&out, &changed).unwrap();
            assert!(!directory.matches(&paths, expected, false).unwrap());
        }
        fs::write(&out, &data[..data.len()-1]).unwrap();
        assert!(!directory.matches(&paths, expected, false).unwrap());
        fs::write(&out, &data).unwrap();
        assert!(directory.matches(&paths, &expected[..1], false).is_err());
        assert!(directory.matches(&[out.clone(), out.clone()], expected, false).is_err());
        fs::rename(&meta, root.join("copy")).unwrap();
        std::os::unix::fs::symlink("copy", &meta).unwrap();
        assert!(directory.matches(&paths, expected, false).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn publication_holds_the_generation_lock_until_the_caller_finishes() {
        let dir = std::env::temp_dir().join(format!("lustr-reuse-lock-{}", std::process::id()));
        fs::create_dir_all(dir.join("stage")).unwrap();
        let (source, target) = (dir.join("stage/data"), dir.join("data"));
        fs::write(&source, b"bytes").unwrap();
        let other = fs::File::open(&dir).unwrap();
        let guard = OutputDirectory::lock(&target).unwrap();
        assert!(!guard.matches(std::slice::from_ref(&target), &[b"bytes"], false).unwrap());
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        assert!(matches!(guard.replace_set((&source, &target), &[]).unwrap(), Replacement::Durable));
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        assert!(guard.matches(std::slice::from_ref(&target), &[b"bytes"], true).unwrap());
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(guard);
        other.try_lock().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn prepared_batch_serializes_other_publishers_until_consumed() {
        let dir = std::env::temp_dir().join(format!("lustr-batch-lock-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("stage")).unwrap();
        let src = dir.join("stage/file");
        let out = dir.join("file");
        fs::write(&src, b"generation").unwrap();
        let other = fs::File::open(&dir).unwrap();
        let batch = Prepared::prepare((&src, &out), &[]).unwrap();
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        let result = batch.commit(|a,b| fs::rename(a,b), fs::File::sync_all).unwrap();
        assert!(matches!(result, Replacement::Durable));
        other.try_lock().unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"generation");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_rename_and_sync_boundary_is_terminal_on_failure() {
        let root = std::env::temp_dir().join(format!("lustr-order-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for sidecars in 0..=2 {
            for fail in 0..=sidecars + 2 {
                let parent = root.join(format!("{sidecars}-{fail}"));
                let stage = parent.join("stage");
                fs::create_dir_all(&stage).unwrap();
                let files: Vec<_> = (0..=sidecars).map(|i| {
                    let src = stage.join(i.to_string());
                    let dst = parent.join(i.to_string());
                    fs::write(&src, format!("new{i}")).unwrap();
                    fs::write(&dst, "old").unwrap();
                    (src, dst)
                }).collect();
                let batch: Vec<_> = files.iter().map(|(a,b)| (a.as_path(), b.as_path())).collect();
                let next = Cell::new(0usize);
                let visit = || {
                    let i = next.get();
                    next.set(i + 1);
                    if i == fail { Err(io::Error::other("injected")) } else { Ok(()) }
                };
                let outcome = Prepared::prepare(batch[sidecars], &batch[..sidecars]).unwrap()
                    .commit(|a,b| {
                        assert_eq!((a,b), batch[next.get()]);
                        visit()?;
                        fs::rename(a,b)
                    }, |_| {
                        assert_eq!(next.get(), sidecars+1);
                        visit()
                    });
                assert_eq!(next.get(), (fail+1).min(sidecars+2));
                match outcome {
                    Err(e) => { assert_eq!(fail, 0); assert_eq!(e.to_string(), "injected"); }
                    Ok(Replacement::Incomplete { replaced, error }) => {
                        assert!(fail > 0 && fail <= sidecars);
                        assert_eq!(replaced, fail);
                        assert_eq!(error.to_string(), "injected");
                    }
                    Ok(Replacement::DurabilityUnknown(e)) => {
                        assert_eq!(fail, sidecars+1);
                        assert_eq!(e.to_string(), "injected");
                    }
                    Ok(Replacement::Durable) => assert_eq!(fail, sidecars+2),
                }
                for (i, (a,b)) in files.iter().enumerate() {
                    assert_eq!(a.exists(), i >= fail);
                    let expected = if i < fail { format!("new{i}") } else { "old".to_owned() };
                    assert_eq!(fs::read_to_string(b).unwrap(), expected);
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn restart_rechecks_the_whole_generation_after_each_installed_file() {
        const CHILD: &str = "LUSTR_PUBLICATION_TEST_STOP";
        if let Ok(stop) = std::env::var(CHILD) {
            let stop: usize = stop.parse().unwrap();
            let mut installed = 0;
            let parent = std::env::current_dir().unwrap();
            let paths: Vec<_> = (0..3).map(|i| {
                (parent.join("stage").join(i.to_string()), parent.join(i.to_string()))
            }).collect();
            let batch: Vec<_> = paths.iter().map(|(a,b)| (a.as_path(), b.as_path())).collect();
            let _ = Prepared::prepare(batch[2], &batch[..2]).unwrap().commit_guarded(|from, to| {
                fs::rename(from, to)?;
                installed += 1;
                // Deliberately leave the private stage and skip all Rust drops.
                if installed == stop { std::process::exit(72); }
                Ok(())
            }, fs::File::sync_all);
            panic!("child never reached the requested interruption");
        }
        let root = std::env::temp_dir().join(format!("lustr-restart-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let expected: &[&[u8]] = &[b"new-metadata", b"new-dependencies", b"new-archive"];
        for stop in 1..=3 {
            let parent = root.join(stop.to_string());
            let stage = parent.join("stage");
            fs::create_dir_all(&stage).unwrap();
            let paths: Vec<_> = (0..3).map(|i| parent.join(i.to_string())).collect();
            for (i, data) in expected.iter().enumerate() {
                fs::write(stage.join(i.to_string()), data).unwrap();
                fs::write(&paths[i], "old").unwrap();
            }
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .current_dir(&parent).env(CHILD, stop.to_string()).output().unwrap();
            assert_eq!(result.status.code(), Some(72), "{result:?}");
            let lock = OutputDirectory::lock(&paths[2]).unwrap();
            // Partial bytes cannot earn a grant. With all three files
            // present the durable path re-syncs every file and directory.
            assert_eq!(lock.matches(&paths, expected, true).unwrap(), stop == 3);
            if stop != 3 {
                let fresh = parent.join("fresh");
                fs::create_dir(&fresh).unwrap();
                let sources: Vec<_> = (0..3).map(|i| fresh.join(i.to_string())).collect();
                for (path, data) in sources.iter().zip(expected) { fs::write(path, data).unwrap(); }
                let file = |i: usize| (sources[i].as_path(), paths[i].as_path());
                assert!(matches!(lock.replace(file(2), &[file(0), file(1)], true).unwrap(),
                    Replacement::Durable));
                assert!(lock.matches(&paths, expected, true).unwrap());
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_verified_renames_restore_exact_previous_names_and_inodes() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("lustr-rollback-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for mask in 0..4 {
            for fail in 0..3 {
                let parent = root.join(format!("{mask}-{fail}"));
                let stage = parent.join("stage");
                fs::create_dir_all(&stage).unwrap();
                let mut previous = Vec::new();
                let files: Vec<_> = (0..3).map(|i| {
                    let src = stage.join(i.to_string());
                    let dst = parent.join(i.to_string());
                    fs::write(&src, format!("new{i}")).unwrap();
                    if i == 2 || mask & (1 << i) != 0 {
                        fs::write(&dst, format!("old{i}")).unwrap();
                        previous.push(Some(fs::metadata(&dst).unwrap().ino()));
                    } else {
                        previous.push(None);
                    }
                    (src, dst)
                }).collect();
                let batch: Vec<_> = files.iter().map(|(a,b)| (a.as_path(), b.as_path())).collect();
                let mut step = 0;
                let outcome = Prepared::prepare(batch[2], &batch[..2]).unwrap()
                    .commit_guarded(|a,b| {
                        step += 1;
                        if step == fail + 1 { return Err(io::Error::other("injected rename failure")); }
                        fs::rename(a,b)
                    }, fs::File::sync_all);
                let error = outcome.err().unwrap().to_string();
                assert!(error.contains("injected rename failure"));
                assert_eq!(error.contains("previous sidecars restored"), fail > 0);
                assert_eq!(step, fail + 1);
                for (i, (_, dst)) in files.iter().enumerate() {
                    if let Some(ino) = previous[i] {
                        assert_eq!(fs::metadata(dst).unwrap().ino(), ino);
                        assert_eq!(fs::read_to_string(dst).unwrap(), format!("old{i}"));
                    } else {
                        assert!(!dst.exists());
                    }
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn guarded_recovery_preserves_other_writers_and_never_replays_uncertain_sync() {
        let root = std::env::temp_dir().join(format!("lustr-uncertain-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for case in ["intervening", "sync", "recovery-sync", "success"] {
            let parent = root.join(case);
            let stage = parent.join("stage");
            fs::create_dir_all(&stage).unwrap();
            let (x, y) = (parent.join("meta"), parent.join("archive"));
            let (a, b) = (stage.join("meta"), stage.join("archive"));
            for file in [&x, &y] { fs::write(file, "old").unwrap(); }
            for file in [&a, &b] { fs::write(file, "new").unwrap(); }
            let mut attempts = 0;
            let result = Prepared::prepare((&b, &y), &[(&a, &x)]).unwrap()
                .commit_guarded(|from,to| {
                    attempts += 1;
                    if to == y && case == "intervening" {
                        let other = parent.join("other");
                        fs::write(&other, "other")?;
                        fs::rename(other, &x)?;
                        return Err(io::Error::other("intervening"));
                    }
                    if to == y && case == "recovery-sync" { return Err(io::Error::other("archive")); }
                    fs::rename(from, to)
                }, |dir| if case.ends_with("sync") { Err(io::Error::other("sync")) } else { dir.sync_all() })
                .unwrap();
            assert_eq!(attempts, 2);
            let expected = match (case, result) {
                ("intervening", Replacement::Incomplete { replaced: 1, error }) => {
                    assert!(error.to_string().contains("changed before recovery"));
                    ("other", "old")
                }
                ("recovery-sync", Replacement::Incomplete { replaced: 1, error }) => {
                    assert!(error.to_string().contains("recovery could not be confirmed"));
                    ("old", "old")
                }
                ("sync", Replacement::DurabilityUnknown(_)) | ("success", Replacement::Durable) => ("new", "new"),
                _ => panic!("unexpected guarded publication disposition for {case}"),
            };
            assert_eq!(fs::read_to_string(x).unwrap(), expected.0);
            assert_eq!(fs::read_to_string(y).unwrap(), expected.1);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reject_aliases_and_symlinks_before_any_replacement() {
        let root = std::env::temp_dir().join(format!("lustr-preflight-{}", std::process::id()));
        let stage = root.join("stage");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&stage).unwrap();
        let (a,b) = (stage.join("a"),stage.join("b"));
        let (x,y) = (root.join("x"),root.join("y"));
        fs::write(&a,"a").unwrap();
        fs::write(&b,"b").unwrap();
        fs::write(&x,"old").unwrap();
        assert!(replace_set((&a,&x), &[(&a,&y)]).is_err());
        assert!(replace_set((&b,&x), &[(&a,&x)]).is_err());
        std::os::unix::fs::symlink(&x,&y).unwrap();
        assert!(replace_set((&b,&y), &[(&a,&x)]).is_err());
        fs::remove_file(&y).unwrap();
        fs::remove_file(&b).unwrap();
        std::os::unix::fs::symlink(&a,&b).unwrap();
        assert!(replace_set((&b,&y), &[(&a,&x)]).is_err());
        assert_eq!(fs::read_to_string(&x).unwrap(),"old");
        assert!(a.exists() && !y.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
