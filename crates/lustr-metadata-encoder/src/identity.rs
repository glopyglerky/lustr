// Copyright the Rust Project Developers. Licensed under MIT OR Apache-2.0.
// Adapted from rustc_span/src/def_id.rs, rustc_hir_id/src/definitions.rs,
// rustc_hir_id/src/def_path_hash_map.rs and rustc_symbol_mangling/src/v0.rs
// at 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494. See source-slices.json.
use alloc::string::String;
use core::hash::{Hash, Hasher};
use crate::upstream::stable_hash::{FromStableHash, SipHasher128Hash, StableSipHasher128};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Hash64(u64);
impl FromStableHash for Hash64 {
    type Hash = SipHasher128Hash;
    fn from(SipHasher128Hash([first, _]): Self::Hash) -> Self { Self(first) }
}

pub(crate) fn stable_crate_id(name: &str, metadata: &str, cfg_version: &str) -> u64 {
    let mut hasher = StableSipHasher128::new();
    name.hash(&mut hasher);
    // A direct invocation can omit -Cmetadata. The empty list contributes
    // the domain separator but no length or data for a nonexistent entry.
    hasher.write(b"metadata");
    if !metadata.is_empty() {
        hasher.write_usize(metadata.len());
        hasher.write(metadata.as_bytes());
    }
    hasher.write(b"lib");
    // Compiler identity is an explicit retained SDK input, never a daemon's
    // mutable RUSTC_FORCE_RUSTC_VERSION environment value.
    hasher.write(cfg_version.as_bytes());
    hasher.finish::<Hash64>().0
}

// Preserve every original discriminant. Removing unused variants would change
// both the original DefKey encoding and its stable hash.
#[allow(dead_code)]
#[derive(Clone, Copy)]
enum DefPathData<'a> {
    CrateRoot, Impl, ForeignMod, Use, GlobalAsm, TypeNs(&'a str), ValueNs(&'a str),
    MacroNs(&'a str), LifetimeNs(&'a str), Closure, TestBinderConstraints, Ctor,
    AnonConst, OpaqueTy, OpaqueLifetime(&'a str), AnonAssocTy(&'a str),
    SyntheticCoroutineBody, NestedStatic,
}

pub(crate) fn function_path_hash(root_hash: u64, name: &str) -> u64 {
    child_path_hash(root_hash, DefPathData::ValueNs(name))
}

pub(crate) fn type_path_hash(parent: u64, name: &str) -> u64 {
    child_path_hash(parent, DefPathData::TypeNs(name))
}

pub(crate) fn lifetime_path_hash(parent: u64, name: &str) -> u64 {
    child_path_hash(parent, DefPathData::LifetimeNs(name))
}

pub(crate) fn unit_constructor_hash(parent: u64) -> u64 {
    child_path_hash(parent, DefPathData::Ctor)
}

pub(crate) fn sole_impl_hash(parent: u64) -> u64 {
    impl_path_hash(parent, 0)
}

pub(crate) fn use_path_hash(parent: u64, ordinal: u32) -> u64 {
    disambiguated_hash(parent, DefPathData::Use, ordinal)
}

pub(crate) fn impl_path_hash(parent: u64, ordinal: u32) -> u64 {
    disambiguated_hash(parent, DefPathData::Impl, ordinal)
}

fn child_path_hash(parent: u64, data: DefPathData<'_>) -> u64 {
    disambiguated_hash(parent, data, 0)
}

fn disambiguated_hash(parent: u64, data: DefPathData<'_>, ordinal: u32) -> u64 {
    let mut hasher = StableSipHasher128::new();
    Hash64(parent).hash(&mut hasher);
    core::mem::discriminant(&data).hash(&mut hasher);
    if let DefPathData::TypeNs(name) | DefPathData::ValueNs(name) | DefPathData::LifetimeNs(name) = data {
        name.hash(&mut hasher);
    }
    ordinal.hash(&mut hasher);
    hasher.finish::<Hash64>().0
}

/// Flat ordinary item specialization of the original V0SymbolMangler.
/// The parent is the real crate identity; the namespace is ValueNs; there are
/// no erased generic arguments, shims or invented export_name attributes.
pub(crate) fn function_symbol(name: &str, crate_name: &str, stable_id: u64) -> String {
    value_symbol(name, crate_name, stable_id, None)
}

/// Inherent methods include the impl's namespace and the receiver type.
/// Ordinary rlibs use the source-order Impl DefKey disambiguator. Its
/// variable width also moves the crate path that the self type references.
pub(crate) fn value_symbol(name: &str, crate_name: &str, stable_id: u64, owner: Option<(&str, u32)>) -> String {
    nested_value_symbol(name, crate_name, stable_id, owner, None)
}

pub(crate) fn nested_value_symbol(name: &str, crate_name: &str, stable_id: u64, owner: Option<(&str, u32)>, module: Option<&str>) -> String {
    method_path(name, crate_name, stable_id, owner, module, None)
}

pub(crate) fn trait_symbol(name: &str, crate_name: &str, stable_id: u64, family: &str,
    receiver: &str, ordinal: u32, primitive: Option<crate::ScalarType>) -> String {
    method_path(name, crate_name, stable_id, Some((receiver, ordinal)), None, Some((family, primitive)))
}

fn push_crate(out: &mut String, crate_name: &str, stable_id: u64) {
    out.push('C');
    // v0::push_disambiguator_fixed_len. Its fixed width is part of this pin.
    if let Some(x) = stable_id.checked_sub(1) {
        out.push('s');
        if let Some(x) = x.checked_sub(1) { push_base62(x, out, true); }
        out.push('_');
    }
    push_ident(crate_name, out);
}

pub(crate) fn overflow_symbol(op: &str, stable_id: u64) -> String {
    let mut out = String::from("_RNvNtNt");
    push_crate(&mut out, "core", stable_id);
    push_ident("panicking", &mut out);
    push_ident("panic_const", &mut out);
    push_ident(&alloc::format!("panic_const_{op}_overflow"), &mut out);
    out
}

fn method_path(name: &str, crate_name: &str, stable_id: u64, owner: Option<(&str, u32)>,
    module: Option<&str>, family: Option<(&str, Option<crate::ScalarType>)>) -> String {
    let mut out = String::from("_RNv");
    if let Some((_, ordinal)) = owner {
        out.push(if family.is_some() { 'X' } else { 'M' });
        if ordinal > 0 {
            out.push('s');
            push_integer_62(ordinal as u64 - 1, &mut out);
        }
    }
    // The receiver's back-reference names the parent module when
    // present, including its Nt tag, or the crate for a root impl.
    let owner_start = out.len() - 2;
    if module.is_some() { out.push_str("Nt"); }
    push_crate(&mut out, crate_name, stable_id);
    if let Some(module) = module { push_ident(module, &mut out); }
    let named = |out: &mut String, owner| {
        out.push_str("NtB");
        push_integer_62(owner_start as u64, out);
        push_ident(owner, out);
    };
    if let Some((_, Some(kind))) = family {
        use crate::{IntegerType::*, ScalarType::*};
        out.push(match kind {
            Bool => 'b', Char => 'c',
            Integer(i) => match i {
                Isize => 'i', I8 => 'a', I16 => 's', I32 => 'l', I64 => 'x', I128 => 'n',
                Usize => 'j', U8 => 'h', U16 => 't', U32 => 'm', U64 => 'y', U128 => 'o',
            },
        });
    } else if let Some((owner, _)) = owner { named(&mut out, owner); }
    if let Some((family, _)) = family { named(&mut out, family); }
    // ValueNs disambiguator zero emits no bytes.
    push_ident(name, &mut out);
    out
}

fn push_integer_62(value: u64, out: &mut String) {
    if let Some(x) = value.checked_sub(1) {
        push_base62(x, out, false);
    }
    out.push('_');
}

fn push_base62(mut value: u64, out: &mut String, fixed: bool) {
    // rustc_data_structures::base_n::ToBaseN specialized to u64/base 62.
    const ALPHABET: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut output = [b'0'; 11];
    let mut index = output.len();
    loop {
        index -= 1;
        output[index] = ALPHABET[(value % 62) as usize];
        value /= 62;
        if value == 0 { break; }
    }
    let start = if fixed { 0 } else { index };
    out.push_str(core::str::from_utf8(&output[start..]).unwrap());
}

fn push_ident(ident: &str, output: &mut String) {
    use core::fmt::Write;
    // ASCII identifiers were established by native completion. The upstream
    // punycode branch is deliberately not represented by this first adapter.
    assert!(ident.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric()));
    let _ = write!(output, "{}", ident.len());
    if let Some('_' | '0'..='9') = ident.chars().next() { output.push('_'); }
    output.push_str(ident);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_pinned_reference_crate_identity_is_preserved() {
        assert_eq!(stable_crate_id("consumer", "native_consumer_v1", "1.102.0-nightly (5b7b37aef 2026-11-08)"), 5585881185830709363);
        assert_eq!(stable_crate_id("provider", "", "1.102.0-nightly (5b7b37aef 2026-11-08)"), 9424528099930306404);
    }

    #[test]
    fn impl_number_and_crate_backreference_match_pinned_sdk_symbols() {
        let stable_id = 1747825722895182156;
        for (ordinal, method, expected) in [
            (0, "get0", "_RNvMCs2573K02ghL4_3pkgNtB2_5Token4get0"),
            (1, "get1", "_RNvMs_Cs2573K02ghL4_3pkgNtB4_5Token4get1"),
            (2, "get2", "_RNvMs0_Cs2573K02ghL4_3pkgNtB5_5Token4get2"),
            (63, "get63", "_RNvMsZ_Cs2573K02ghL4_3pkgNtB5_5Token5get63"),
            (64, "get64", "_RNvMs10_Cs2573K02ghL4_3pkgNtB6_5Token5get64"),
            (128, "get128", "_RNvMs22_Cs2573K02ghL4_3pkgNtB6_5Token6get128"),
        ] {
            assert_eq!(value_symbol(method, "pkg", stable_id, Some(("Token", ordinal))), expected);
        }
    }

    #[test]
    fn original_stable_hash_matches_core_namespace_extraction() {
        struct Original([u64; 2]);
        impl rustc_stable_hash::FromStableHash for Original {
            type Hash = rustc_stable_hash::SipHasher128Hash;
            fn from(rustc_stable_hash::SipHasher128Hash(words): Self::Hash) -> Self { Self(words) }
        }
        struct Adapted([u64; 2]);
        impl FromStableHash for Adapted {
            type Hash = SipHasher128Hash;
            fn from(SipHasher128Hash(words): Self::Hash) -> Self { Self(words) }
        }
        for len in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 63, 64, 129, 1024, 8193] {
            let bytes: alloc::vec::Vec<_> = (0..len).map(|n| (n * 113) as u8).collect();
            let mut original = rustc_stable_hash::StableSipHasher128::new();
            let mut adapted = StableSipHasher128::new();
            for piece in bytes.chunks(7) { original.write(piece); adapted.write(piece); }
            original.write_usize(len); adapted.write_usize(len);
            original.write_u64(u64::MAX); adapted.write_u64(u64::MAX);
            "definition".hash(&mut original); "definition".hash(&mut adapted);
            assert_eq!(original.finish::<Original>().0, adapted.finish::<Adapted>().0);
        }
    }
}
