//! Focused check against a real source-built exclusive-native package.
//! Run with a nonempty RUSTC_WRAPPER and the package root as the first argument.
#[path = "native-query.rs"] mod native_query;
use native_query::{query, NativeQuery};
use std::{path::Path,process::Command};
fn main() {
 let root=std::env::args_os().nth(1).unwrap(); let root=Path::new(&root);
 let wrapper=std::env::var_os("RUSTC_WRAPPER").unwrap(); assert!(!wrapper.is_empty());
 for name in ["lust", "lust-core"] {
  let helper=root.join("bin").join(name);
  let denied=Command::new(&helper).arg("--lustr-runtime-identity").output().unwrap();
  assert_eq!(denied.status.code(),Some(2)); assert!(String::from_utf8_lossy(&denied.stderr).contains("RUSTC_WRAPPER"));
  let accepted=query(&helper, NativeQuery::Identity).unwrap();
  assert!(accepted.status.success() && accepted.stderr.is_empty());
  assert!(String::from_utf8(accepted.stdout).unwrap().starts_with("lustr-exclusive-native-v1\nbuild="));
 }
 for request in [NativeQuery::HostCfg,NativeQuery::WasmCfg] {
  let accepted=query(&root.join("bin/lust-core"),request).unwrap();
  assert!(accepted.status.success() && accepted.stderr.is_empty());
  assert!(String::from_utf8(accepted.stdout).unwrap().contains("target_arch="));
 }
 let denied=Command::new(root.join("bin/lust-core")).arg("not-a-source.rs").output().unwrap();
 assert_eq!(denied.status.code(),Some(2)); assert!(String::from_utf8_lossy(&denied.stderr).contains("RUSTC_WRAPPER"));
 assert_eq!(std::env::var_os("RUSTC_WRAPPER"),Some(wrapper));
 println!("real helper identity/cfg queries pass; compiler delegation and parent admission remain enforced");
}
