//! Original-reader and linker qualification of the shared target adapters.
//! Original Rust code objects are preserved. This does not qualify native
//! Darwin body emission, object rebinding, or the installed Cargo entry.
#![allow(dead_code)]
#[path = "../../lustr-native-core/src/metadata_archive.rs"]
mod archive;
use lustr_metadata_encoder as metadata;
use object::{Object as _, ObjectSection as _};
use sha2::{Digest, Sha256};
use std::{io::Cursor, path::Path};

const RECEIPT: &[u8] = include_bytes!("../../../docs/compiler-set/evidence/darwin-metadata-sdk-20261231/receipt.json");
const RECEIPT_SHA256: &str = "161854cd6b026e47cb51c3fd0f54b476ef2322d5b022c4294b8ad873232d121a";
fn hash(bytes: &[u8]) -> String { Sha256::digest(bytes).iter().map(|b|format!("{b:02x}")).collect() }

fn empty(sdk: &metadata::Sdk) -> Vec<u8> {
    // Explicit declaration fixture, not a native semantic/checker verdict.
    let source = "#![no_std]\npub fn answer(x:u64)->u64{x^85}\n";
    let span = |lo:usize,hi:usize| metadata::Span {file:0,lo:lo as u32,hi:hi as u32};
    let name = source.find("answer").unwrap();
    let parameter = source.find("x:").unwrap();
    let function = metadata::Function {
        module:None,receiver:None,definition:metadata::NativeId {krate:1,path:2},name:"answer".into(),
        name_span:span(name,name+6),span:span(source.find("pub fn").unwrap(),source.rfind('}').unwrap()+1),
        no_mangle:false,extern_c:false,public:true,docs:vec![],inline_never:false,const_body:None,
        parameters:vec![metadata::Parameter {name:"x".into(),span:span(parameter,parameter+1),
            ty:metadata::InputType::Value(metadata::ScalarType::Integer(metadata::IntegerType::U64))}],
        result:metadata::ScalarType::Integer(metadata::IntegerType::U64),calls:vec![],
    };
    metadata::encode_check(&metadata::Input {
        modules: &[], crate_name: "empty", metadata: "darwin_adapter_v1", extra_filename: "",
        embed_metadata: None, source_path: "/qualification/empty.rs", working_directory: "/qualification",
        source, root_span: metadata::Span {file:0,lo:0,hi:source.len() as u32},
        profile: metadata::Profile {overflow_checks:true,debug_assertions:true,panic_abort:true},
        functions:&[function],aliases:&[],templates:&[],traits:&[],records:&[],constants:&[],reexports:&[],
        emitted:&[],backend_helpers:&[],objects:&[],
    }, sdk).unwrap()
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(args.len(), 4, "SDK ORIGINAL_CONSTRUCTION_OUTPUT NEW_OUTPUT");
    let sdk_root = Path::new(&args[1]);
    let original = Path::new(&args[2]);
    let output = Path::new(&args[3]);
    std::fs::create_dir(output).unwrap();
    assert_eq!(hash(RECEIPT), RECEIPT_SHA256);
    let receipt_path = output.join("sdk-receipt.json");
    std::fs::write(&receipt_path, RECEIPT).unwrap();
    let sdk = lustr_metadata_sdk::open_bound(&receipt_path, sdk_root, RECEIPT_SHA256).unwrap();
    assert_eq!(sdk.target(), metadata::MetadataTarget::DarwinArm64);
    let facts: serde_json::Value = serde_json::from_slice(RECEIPT).unwrap();
    let original_meta = std::fs::read(original.join("libconsumer.rmeta")).unwrap();
    let original_ar = std::fs::read(original.join("libconsumer.rlib")).unwrap();
    assert_eq!(hash(&original_meta), facts["reference"]["metadata"]["sha256"]);
    assert_eq!(hash(&original_ar), facts["reference"]["rlib"]["sha256"]);
    let target = sdk.target();
    let wrapped = archive::wrapper_for_target(target, Some(11 << 16), b".rmeta", &original_meta).unwrap();
    let file = object::File::parse(wrapped.as_slice()).unwrap();
    assert_eq!(file.format(), object::BinaryFormat::MachO);
    assert_eq!(file.architecture(), object::Architecture::Aarch64);
    assert_eq!(file.section_by_name(".rmeta").unwrap().data().unwrap(), original_meta);
    assert!(archive::wrapper_for_target(target,None,b".rmeta",&original_meta).is_err());
    assert!(archive::wrapper_for_target(target,Some(10<<16),b".rmeta",&original_meta).is_err());
    assert!(archive::wrapper_for_target(metadata::MetadataTarget::LinuxX86_64,Some(11<<16),b".rmeta",&original_meta).is_err());
    assert_eq!(archive::wrapper_for_target(metadata::MetadataTarget::LinuxX86_64,None,b".rmeta",b"same").unwrap(),archive::wrapper(b".rmeta",b"same").unwrap());
    std::fs::write(output.join("metadata.o"), &wrapped).unwrap();
    // Retain every original code member byte. Only the metadata container is
    // re-emitted; this probe cannot stand in for native Mach-O body emission.
    let parsed = object::read::archive::ArchiveFile::parse(original_ar.as_slice()).unwrap();
    let mut members = Vec::new();
    for entry in parsed.members() {
        let entry = entry.unwrap();
        let name = std::str::from_utf8(entry.name()).unwrap();
        let data = if name == "lib.rmeta" { &wrapped } else { entry.data(original_ar.as_slice()).unwrap() };
        members.push(ar_archive_writer::NewArchiveMember::new(data,&ar_archive_writer::DEFAULT_OBJECT_READER,name.into()));
    }
    let mut archive = Cursor::new(Vec::new());
    ar_archive_writer::write_archive_to_stream(&mut archive,&members,ar_archive_writer::ArchiveKind::Darwin,false,None).unwrap();
    let archive = archive.into_inner();
    let checked = object::read::archive::ArchiveFile::parse(archive.as_slice()).unwrap();
    assert_eq!(checked.members().count(),members.len());
    for (expected,actual) in members.iter().zip(checked.members()) {
        let actual=actual.unwrap();assert_eq!(actual.name(),expected.member_name.as_bytes());
        assert_eq!(actual.data(archive.as_slice()).unwrap(),expected.buf.as_ref().as_ref());
    }
    std::fs::write(output.join("libconsumer.rlib"),&archive).unwrap();
    let encoded = empty(&sdk);
    std::fs::write(output.join("libempty.rmeta"),&encoded).unwrap();
    assert!(metadata::read_scalar_crate(&encoded,&sdk).is_some());
    let mut wrong: serde_json::Value = serde_json::from_slice(RECEIPT).unwrap();
    wrong["target"] = "x86_64-unknown-linux-gnu".into();
    let changed=serde_json::to_vec(&wrong).unwrap();std::fs::write(&receipt_path,&changed).unwrap();
    assert!(lustr_metadata_sdk::open_bound(&receipt_path,sdk_root,RECEIPT_SHA256).is_err());
    assert!(lustr_metadata_sdk::open_bound(&receipt_path,sdk_root,&hash(&changed)).is_err());
    // Even a separately supplied digest cannot turn Darwin core bytes into
    // Linux core identity at the checked adapter boundary.
    let deps=sdk.clone();
    assert!(deps.clone().with_core_metadata_checked(b"not core metadata").is_err());
    std::fs::write(&receipt_path,RECEIPT).unwrap();
    let report=serde_json::json!({"passed":true,"sdk_target":target.triple(),"sdk_receipt_sha256":RECEIPT_SHA256,
        "metadata_wrapper_sha256":hash(&wrapped),"rlib_sha256":hash(&archive),"encoded_metadata_sha256":hash(&encoded),
        "original_code_members_preserved":true,"native_body_emission_qualified":false,"installed_package_qualified":false});
    std::fs::write(output.join("report.json"),serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!("{report}");
}
