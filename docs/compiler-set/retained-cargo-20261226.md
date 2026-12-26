# Retained Cargo integration candidate, December 26

Base `3a8d2c63`. This is a development record. Previous qualification and performance results apply to their original sources.

## Dependency repair

The native and metadata SDK manifests required incompatible exact versions of serde_json and sha2. The native root now uses the same object 0.41 typed ELF API, serde_json and sha2 as the shared artifact code. Both roots use the same pinned Unicode normalization as the declared Rust source. The macro components keep the versions in their checked-in locks and the donor’s dependency graph. The reviewed metadata dependency set removes generic-array and version_check. No new package names or compiler services are added.

Verify with frozen Cargo metadata on all six manifests, the source and negative provenance controls, metadata encoder tests and qualification archive tests. These controls establish dependency consistency and source identity. They do not qualify compiler coverage or speed.
