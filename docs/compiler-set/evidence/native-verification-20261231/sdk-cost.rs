use std::{fs,path::PathBuf,time::Instant};
fn main() {
    let mut args=std::env::args_os().skip(1);
    let root=PathBuf::from(args.next().unwrap());
    let receipt=root.join("lib/lustr-metadata/sdk-receipt.json");
    let digest=args.next().unwrap().into_string().unwrap();
    let started=Instant::now();
    let sdk=lustr_metadata_sdk::open_bound(&receipt,&root,&digest).unwrap();
    let time=started.elapsed();
    let status=fs::read_to_string("/proc/self/status").unwrap();
    let mem=status.lines().find(|s|s.starts_with("VmHWM:")).unwrap().split_whitespace().nth(1).unwrap();
    println!("{} {} {}",time.as_nanos(),mem,sdk.overflow_symbol("add").unwrap());
}
