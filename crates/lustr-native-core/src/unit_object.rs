//! Bounded ELF object validation for the first native freestanding unit seam.
//! This validates actual emitted symbols, never inferred library names.
use std::collections::{BTreeSet,BTreeMap};

fn part(b: &[u8], at: usize, n: usize) -> Result<&[u8], String> {
    b.get(at..at.checked_add(n).ok_or("ELF range overflow")?).ok_or("truncated ELF".into())
}
fn word(b: &[u8], at: usize, n: usize) -> Result<u64, String> {
    let mut out = [0; 8]; out[..n].copy_from_slice(part(b, at, n)?); Ok(u64::from_le_bytes(out))
}
fn number(b: &[u8], at: usize, n: usize) -> Result<usize, String> {
    word(b, at, n)?.try_into().map_err(|_| "ELF offset exceeds host address space".into())
}

pub(crate) struct Symbols {
    pub defined: BTreeSet<Vec<u8>>,
    pub functions: BTreeSet<Vec<u8>>,
    pub undefined: BTreeSet<Vec<u8>>,
    pub kinds:BTreeMap<Vec<u8>,SymbolKind>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum SymbolKind { Unknown, Function, Data, ThreadLocal }

pub(crate) fn symbols(bytes: &[u8]) -> Result<Symbols, String> {
    inspect_symbols(bytes, |_, _, _| Ok(()))
}

/// Rebind compiler-owned nonlocal symbols in one fully validated ELF64
/// relocatable object. Keep every index, section payload and relocation in
/// place. A string can be shared by local symbols or section names, or be
/// the suffix of a longer string. Never overwrite it in place.
pub(crate) fn rebind(
    bytes: &[u8], mapping: &BTreeMap<String, String>,
) -> Result<(Symbols, Vec<u8>), String> {
    const LIMIT: usize = 64 * 1024 * 1024;
    let mut result = Vec::new();
    let mut table = None;
    let old = inspect_symbols(bytes, |header, symbol, name| {
        let Ok(key) = std::str::from_utf8(name) else { return Ok(()); };
        let Some(replacement) = mapping.get(key) else { return Ok(()); };
        if replacement.is_empty() || replacement.as_bytes().contains(&0) {
            return Err("invalid native linkage name".into());
        }
        let (stored, start) = if let Some(t) = table { t } else {
            // Preserve the old offsets, including those used by LLVM objects
            // sharing the string table with section headers.
            let at = number(bytes, header + 24, 8)?;
            let size = number(bytes, header + 32, 8)?;
            let names = part(bytes, at, size)?;
            if word(bytes, header + 8, 8)? != 0 || word(bytes, header + 48, 8)? > 1
                || names.first() != Some(&0) || names.last() != Some(&0)
            {
                return Err("unsupported ELF linkage string table".into());
            }
            let append = at + size != bytes.len();
            let start = if append { bytes.len() } else { at };
            if start + size > LIMIT { return Err("relocated ELF string table exceeds object bound".into()); }
            result.reserve(start + size + 128);
            result.extend_from_slice(bytes);
            if append { result.extend_from_slice(names); }
            table = Some((header, start));
            (header, start)
        };
        if stored != header || replacement.len() >= LIMIT - result.len() {
            return Err("ELF linkage exceeds the single bounded string table".into());
        }
        let offset = (result.len() - start) as u32;
        result[symbol..symbol + 4].copy_from_slice(&offset.to_le_bytes());
        result.extend_from_slice(replacement.as_bytes());
        result.push(0);
        Ok(())
    })?;
    let (header, start) = table.ok_or("no emitted native linkage to rebind")?;
    let size = (result.len() - start) as u64;
    result[header + 24..header + 32].copy_from_slice(&(start as u64).to_le_bytes());
    result[header + 32..header + 40].copy_from_slice(&size.to_le_bytes());
    Ok((old, result))
}

fn inspect_symbols(
    bytes: &[u8], mut visit: impl FnMut(usize, usize, &[u8]) -> Result<(), String>,
) -> Result<Symbols, String> {
    if bytes.len() > 64 * 1024 * 1024 || part(bytes, 0, 7)? != b"\x7fELF\x02\x01\x01"
        || word(bytes, 16, 2)? != 1 || word(bytes, 18, 2)? != 62
        || word(bytes, 20, 4)? != 1 || word(bytes, 52, 2)? != 64
    { return Err("expected a bounded x86_64 little-endian ELF relocatable object".into()); }
    let base = number(bytes, 40, 8)?;
    let stride = number(bytes, 58, 2)?;
    let count = number(bytes, 60, 2)?;
    if stride != 64 || count == 0 { return Err("unsupported ELF section table".into()); }
    part(bytes, base, count.checked_mul(stride).ok_or("ELF section count overflow")?)?;
    let mut out = Symbols { defined: BTreeSet::new(), functions: BTreeSet::new(), undefined: BTreeSet::new(),kinds:BTreeMap::new() };
    let mut tables = 0;
    for n in 0..count {
        let sh = base + n * stride;
        if word(bytes, sh + 4, 4)? != 2 { continue; }
        tables += 1;
        let at = number(bytes, sh + 24, 8)?;
        let size = number(bytes, sh + 32, 8)?;
        let link = number(bytes, sh + 40, 4)?;
        if link >= count || number(bytes, sh + 56, 8)? != 24 || size % 24 != 0 {
            return Err("invalid ELF symbol table".into());
        }
        part(bytes, at, size)?;
        let strings = base + link * stride;
        if word(bytes, strings + 4, 4)? != 3 { return Err("ELF symbols lack a string table".into()); }
        let names = part(bytes, number(bytes, strings + 24, 8)?, number(bytes, strings + 32, 8)?)?;
        for sym in (at..at + size).step_by(24).skip(1) {
            let name = number(bytes, sym, 4)?;
            let info = part(bytes, sym + 4, 1)?[0];
            let binding = info >> 4;
            if binding == 0 { continue; }
            if !matches!(binding, 1 | 2) { return Err("unqualified ELF symbol binding".into()); }
            let tail = names.get(name..).ok_or("invalid ELF symbol name offset")?;
            let end = tail.iter().position(|b| *b == 0).ok_or("unterminated ELF symbol name")?;
            if end == 0 { return Err("unnamed nonlocal ELF symbol".into()); }
            let kind=match info&15{0=>SymbolKind::Unknown,1=>SymbolKind::Data,2=>SymbolKind::Function,6=>SymbolKind::ThreadLocal,_=>return Err("unqualified ELF symbol kind".into())};
            visit(strings, sym, &tail[..end])?;
            let key=tail[..end].to_vec();
            if let Some(old)=out.kinds.get_mut(&key){if *old==SymbolKind::Unknown{*old=kind;}else if kind!=SymbolKind::Unknown&&*old!=kind{return Err("contradictory ELF symbol kinds".into());}}
            else{out.kinds.insert(key,kind);}
            let section=number(bytes,sym+6,2)?;
            if kind==SymbolKind::ThreadLocal&&section!=0&&(section>=count||word(bytes,base+section*stride+8,8)?&0x400==0){return Err("ELF TLS definition is outside a TLS section".into());}
            if section == 0 { out.undefined.insert(tail[..end].to_vec()); }
            else {
                if !out.defined.insert(tail[..end].to_vec()) {
                    return Err("duplicate nonlocal ELF symbol definition".into());
                }
                if info & 15 == 2 {
                    if section>=count || word(bytes,base+section*stride+8,8)? & 4 == 0 {
                        return Err("ELF function is outside an executable section".into());
                    }
                    let value=number(bytes,sym+8,8)?;let len=number(bytes,sym+16,8)?;
                    let section_len=number(bytes,base+section*stride+32,8)?;
                    if len==0 || value.checked_add(len).is_none_or(|end|end>section_len){return Err("ELF function is outside its section".into());}
                    out.functions.insert(tail[..end].to_vec());
                }
            }
        }
    }
    if tables != 1 { return Err("expected exactly one ELF symbol table".into()); }
    Ok(out)
}

/// Evidence for each actual undefined use in the fixed x86_64/O0 C ABI.
/// STT_NOTYPE alone proves nothing. Admit direct call/jump relocations and
/// original 64-bit location loads; unrepresented address-taking/use refuses.
pub(crate) fn dependency_uses(bytes:&[u8])->Result<BTreeMap<Vec<u8>,SymbolKind>,String>{
    let symbols=symbols(bytes)?;let base=number(bytes,40,8)?;let count=number(bytes,60,2)?;
    let table=(0..count).find(|&n|word(bytes,base+n*64+4,4)==Ok(2)).ok_or("ELF missing symbol table")?;
    let sh=base+table*64;let at=number(bytes,sh+24,8)?;let size=number(bytes,sh+32,8)?;let link=number(bytes,sh+40,4)?;
    let strsh=base+link*64;let names=part(bytes,number(bytes,strsh+24,8)?,number(bytes,strsh+32,8)?)?;
    let mut uses=BTreeMap::new();
    for n in 0..count{
        let sh=base+n*64;if word(bytes,sh+4,4)?!=4{continue;}
        if number(bytes,sh+40,4)?!=table||number(bytes,sh+56,8)?!=24{return Err("unqualified ELF relocation table".into());}
        let target=number(bytes,sh+44,4)?;if target>=count{return Err("ELF relocation target".into());}
        let target=base+target*64;let executable=word(bytes,target+8,8)?&4!=0;
        let code=part(bytes,number(bytes,target+24,8)?,number(bytes,target+32,8)?)?;
        let start=number(bytes,sh+24,8)?;let len=number(bytes,sh+32,8)?;if len%24!=0{return Err("ELF relocation size".into());}part(bytes,start,len)?;
        for r in(start..start+len).step_by(24){
            let info=word(bytes,r+8,8)?;let index=(info>>32)as usize;if index>=size/24{return Err("ELF relocation symbol index".into());}let sym=at+24*index;
            if number(bytes,sym+6,2)?!=0||part(bytes,sym+4,1)?[0]>>4==0{continue;}
            let name=number(bytes,sym,4)?;let tail=names.get(name..).ok_or("ELF relocation symbol name")?;let end=tail.iter().position(|&b|b==0).ok_or("ELF relocation unterminated name")?;let name=tail[..end].to_vec();
            if name.is_empty(){return Err("unnamed nonlocal ELF dependency".into());}
            let offset=number(bytes,r,8)?;let addend=word(bytes,r+16,8)?as i64;part(code,offset,4)?;
            if !executable||addend!=-4{return Err("native dependency use lacks qualified instruction evidence".into());}
            let kind=match info as u32{
                4 if offset>0&&matches!(code[offset-1],0xe8|0xe9)=>SymbolKind::Function,
                // RIP-relative qword load, or the original GOT address load
                // immediately followed by a qword read through that address.
                2 if offset>=3&&code[offset-3]==0x48&&code[offset-2]==0x8b&&code[offset-1]&0xc7==5=>SymbolKind::Data,
                9|42 if offset>=3&&part(code,offset-3,3)?==[0x48,0x8b,0x05]&&part(code,offset+4,2)?==[0x48,0x8b]&&part(code,offset+6,1)?[0]&0xc7==0=>SymbolKind::Data,
                _=>return Err("native dependency use has unrepresented relocation/instruction evidence".into()),
            };
            let declared=*symbols.kinds.get(&name).ok_or("native dependency has no symbol kind record")?;if declared!=SymbolKind::Unknown&&declared!=kind{return Err("native dependency declaration/use kind mismatch".into());}
            if uses.insert(name,kind).is_some_and(|old|old!=kind){return Err("native dependency has contradictory function/data uses".into());}
        }
    }
    if uses.keys().cloned().collect::<BTreeSet<_>>()!=symbols.undefined{return Err("native dependency lacks actual use evidence".into());}Ok(uses)
}

#[cfg(all(test, feature = "exclusive-native"))]
mod linkage_tests {
    use super::*;
    use object::write::{Object, Relocation, StandardSection, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, Object as _, ObjectSection as _,
        ObjectSymbol as _, RelocationFlags, SymbolFlags, SymbolScope};

    fn fixture() -> Vec<u8> {
        let mut elf = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
        let text = elf.section_id(StandardSection::Text);
        elf.append_section_data(text, &[0xe8, 0, 0, 0, 0, 0xc3], 1);
        let symbol = |name: &str, section, scope, size| Symbol {
            name: name.as_bytes().to_vec(), section, scope, size, value: 0,
            kind: object::SymbolKind::Text, weak: false, flags: SymbolFlags::None,
        };
        elf.add_symbol(symbol("local_call", SymbolSection::Section(text), SymbolScope::Compilation, 6));
        elf.add_symbol(symbol("call", SymbolSection::Section(text), SymbolScope::Linkage, 6));
        let callee = elf.add_symbol(symbol("target", SymbolSection::Undefined, SymbolScope::Unknown, 0));
        elf.add_relocation(text, Relocation {
            offset: 1, symbol: callee, addend: -4,
            flags: RelocationFlags::Elf { r_type: object::elf::R_X86_64_PLT32 },
        }).unwrap();
        elf.write().unwrap()
    }

    #[test]
    fn rebinding_preserves_local_names_code_and_relocations() {
        let bytes = fixture();
        let mapping = BTreeMap::from([
            ("call".into(), "longer_caller".into()), ("target".into(), "t".into()),
            ("local_call".into(), "unreachable".into()),
        ]);
        let (before, output) = rebind(&bytes, &mapping).unwrap();
        assert_eq!(rebind(&bytes, &mapping).unwrap().1, output);
        let after = symbols(&output).unwrap();
        assert_eq!(before.defined, BTreeSet::from([b"call".to_vec()]));
        assert_eq!(after.defined, BTreeSet::from([b"longer_caller".to_vec()]));
        assert_eq!(after.undefined, BTreeSet::from([b"t".to_vec()]));
        let old = object::File::parse(bytes.as_slice()).unwrap();
        let new = object::File::parse(output.as_slice()).unwrap();
        let section = |file: &object::File<'_>| {
            let s = file.section_by_name(".text").unwrap();
            let relocs: Vec<_> = s.relocations().map(|(offset, r)| (offset, r.target(), r.addend(), r.flags())).collect();
            (s.data().unwrap().to_vec(), relocs)
        };
        assert_eq!(section(&old), section(&new));
        assert!(new.symbols().any(|s| s.is_local() && s.name() == Ok("local_call")));
        assert_eq!(dependency_uses(&output).unwrap().get(b"t".as_slice()), Some(&SymbolKind::Function));
    }

    #[test]
    fn rebinding_refuses_missing_linkage_and_invalid_tables() {
        let bytes = fixture();
        for (old, new) in [("absent", "new"), ("target", ""), ("call", "cut\0short")] {
            assert!(rebind(&bytes, &BTreeMap::from([(old.into(), new.into())])).is_err());
        }
        let mapping = BTreeMap::from([("call".into(), "renamed".into())]);
        assert!(rebind(&bytes[..bytes.len() - 1], &mapping).is_err());
        let mut malformed = bytes;
        malformed[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(rebind(&malformed, &mapping).is_err());
    }
}
