// Copyright the Rust Project Developers. Licensed under MIT OR Apache-2.0.
// Selected original Linux x86_64 and Darwin arm64 branches of rustc_codegen_ssa::back::metadata
// at 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494. See source-slices.json.
// The caller's completed request fixes ELF, x86_64, little endian, Linux and
// no extra target flags. Other target branches are not silently approximated.
use object::write::{Object, StandardSegment};
use object::{Architecture, BinaryFormat, Endianness, FileFlags, SectionFlags, SectionKind, elf};

/// The deployment target is a declared artifact input, not inferred from the
/// build host. SDK version stays zero as in the original Rust wrapper writer.
/// Public Darwin request admission remains closed until the wider object and
/// SDK installation interfaces carry this target context.
pub(crate) fn wrapper_for_target(
    target: lustr_metadata_encoder::MetadataTarget, deployment_target: Option<u32>,
    section_name: &[u8], data: &[u8],
) -> Result<Vec<u8>, String> {
    match target {
        lustr_metadata_encoder::MetadataTarget::LinuxX86_64 => {
            if deployment_target.is_some() { return Err("Darwin deployment target on Linux metadata".into()); }
            wrapper(section_name, data)
        }
        lustr_metadata_encoder::MetadataTarget::DarwinArm64 => {
            let minos = deployment_target.ok_or("Darwin metadata requires its declared deployment target")?;
            if minos < 0x000b0000 || section_name.is_empty() || section_name.len() > 16 {
                return Err("unrepresented Darwin metadata deployment target or section".into());
            }
            let mut file = Object::new(BinaryFormat::MachO, Architecture::Aarch64, Endianness::Little);
            let mut version = object::write::MachOBuildVersion::default();
            version.platform = object::macho::PLATFORM_MACOS;
            version.minos = minos;
            version.sdk = 0;
            file.set_macho_build_version(version);
            let section = file.add_section(file.segment_name(StandardSegment::Debug).to_vec(), section_name.to_vec(), SectionKind::Debug);
            file.append_section_data(section, data, 1);
            file.write().map_err(|error| format!("original Darwin metadata wrapper: {error}"))
        }
    }
}

pub(crate) fn wrapper(section_name: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let mut file = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    // Original add_gnu_property_note, specialized only after target binding.
    let note = file.add_section(file.segment_name(StandardSegment::Data).to_vec(), b".note.gnu.property".to_vec(), SectionKind::Note);
    let mut note_data = Vec::new();
    for value in [4u32, 16, elf::NT_GNU_PROPERTY_TYPE_0] {
        note_data.extend_from_slice(&value.to_le_bytes());
    }
    note_data.extend_from_slice(b"GNU\0");
    for value in [elf::GNU_PROPERTY_X86_FEATURE_1_AND, 4, 3, 0] {
        note_data.extend_from_slice(&value.to_le_bytes());
    }
    file.append_section_data(note, &note_data, 8);
    // elf_os_abi(Linux) and elf_e_flags(X86_64) are both zero upstream.
    file.flags = FileFlags::Elf { os_abi: elf::ELFOSABI_NONE, abi_version: 0, e_flags: 0 };

    let section = file.add_section(file.segment_name(StandardSegment::Debug).to_vec(), section_name.to_vec(), SectionKind::Debug);
    file.section_mut(section).flags = SectionFlags::Elf { sh_flags: u64::from(elf::SHF_EXCLUDE) };
    file.append_section_data(section, data, 1);
    file.write().map_err(|error| format!("original metadata wrapper: {error}"))
}
