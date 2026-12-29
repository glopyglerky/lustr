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

/// Only a preflighted batch can drive renames. The private, non-Clone
/// token owns its directory handle and is consumed by one attempt.
struct Prepared<'a> {
    primary: Transfer<'a>,
    sidecars: &'a [Transfer<'a>],
    directory: fs::File,
}

impl<'a> Prepared<'a> {
    fn prepare(primary: Transfer<'a>, sidecars: &'a [Transfer<'a>]) -> io::Result<Self> {
        let parent = primary.1.parent().ok_or_else(|| io::Error::other("output parent required"))?;
        let directory = fs::File::open(parent)?;
        // Serialize cooperating writers through the last rename and sync.
        // There is no lockfile to replace, unlink or leave behind on crash.
        // This does not turn several filesystem names into one atomic read.
        #[cfg(target_os = "linux")]
        directory.lock()?;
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

/// Sidecars must precede the single Cargo-consumable output. No caller
/// constructs an ordering vector or receives a reusable permission to commit.
pub(crate) fn replace_set(primary: Transfer<'_>, sidecars: &[Transfer<'_>]) -> io::Result<Replacement> {
    Prepared::prepare(primary, sidecars)?.commit(|from, to| fs::rename(from, to), fs::File::sync_all)
}

#[cfg(test)]
mod replacement_tests {
    use super::*;
    use std::cell::Cell;

    #[cfg(target_os = "linux")]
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
