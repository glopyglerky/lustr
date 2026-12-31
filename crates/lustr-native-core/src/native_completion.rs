//! Completed native facts for the first genuine Rust metadata producer.
//!
//! This is a deliberately closed declaration/body boundary, not a replacement
//! for the full Rust analysis query. It consumes the original native checked
//! program; it neither reparses source nor asks another compiler to accept it.
//! Missing declaration, lint, type, or body representation remains integration
//! work. It never transfers a native-owned function to another body compiler.

use crate::{ast, check::{self, generics::ProjectionReferent}, def, diag, ty};
use std::collections::{BTreeMap, BTreeSet};
use ty::TyIntern;
use crate::driver::imports::{RecordLayout, ConstantBits, FieldType, InputType, MAX_CONSTANT_ELEMENTS, ScalarType, StructCtor, TraitSubject};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Unintegrated(&'static str),
    UnintegratedInventory {
        reason: &'static str,
        files: usize,
        scanned: usize,
        collected: usize,
        inventory: Box<Inventory>,
    },
    Failed(&'static str),
}

/// Count each function once, by the origin of its declaration. Instances
/// and closures inherit the defining span, even if requested by another crate.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Functions {
    plain: usize,
    templates: usize,
    stubs: usize,
    instances: usize,
    closures: usize,
    unclassified: usize,
}

/// Item indices belong to this Program and are consumed before the
/// retained generation is published. Keep diagnostics bounded even for
/// large providers and never expose local names or index sequences.
#[derive(Default, PartialEq, Eq)]
struct ItemSlots(Vec<u32>);

impl std::fmt::Debug for ItemSlots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.len().fmt(f)
    }
}

impl ItemSlots {
    fn items<'a>(&'a self, p: &'a check::collect::Program) -> impl Iterator<Item = &'a ast::Item> {
        self.0.iter().map(|&slot| &p.ast.items[slot as usize])
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Inventory {
    provider: Functions,
    shipped: Functions,
    provider_scanned: usize,
    shipped_scanned: usize,
    trait_defaults: usize,
    provider_structs: usize,
    provider_enums: usize,
    provider_impls: ItemSlots,
    provider_traits: ItemSlots,
    provider_const_fns: usize,
    provider_declarations: usize,
    nominals: ItemSlots,
    aliases: ItemSlots,
    constants: ItemSlots,
    transfers: Vec<def::LocalDefId>,
}

impl Inventory {
    /// The driver assigns scan slots to items, impl methods and nested
    /// functions in source order. Collection appends trait defaults, stubs,
    /// instances and closure bodies. Reconcile both domains by identity before
    /// selecting the declarations that own retained provider facts.
    pub(super) fn reconcile(
        p: &check::collect::Program, scanned: &[(usize, Option<usize>)],
    ) -> Result<(Box<Self>, Vec<def::LocalDefId>), Error> {
        use check::{collect::FnLoc, generics::FnClass};
        let invalid = Error::Failed("native scan and collected declaration identities disagree");
        if p.fns.len() < scanned.len() || p.fn_defs.len() != p.fns.len()
            || p.gx.fn_class.len() != p.fns.len() {
            return Err(invalid);
        }
        let mut counts = Box::<Self>::default();
        let mut provider = Vec::new();
        // A language-trait stub borrows an arbitrary FnLoc. Its span cannot
        // establish ownership. Require the collector's real method identity.
        let mut stubs = BTreeMap::new();
        for (&method, &id) in &p.gx.trait_method_stubs {
            if stubs.insert(id, method).is_some() { return Err(invalid); }
        }
        for (i, function) in p.fns.iter().enumerate() {
            let id = def::LocalDefId(i as u32);
            let class = p.gx.fn_class[i];
            let shipped = if class == FnClass::Stub {
                let Some(method) = stubs.remove(&id) else { return Err(invalid); };
                if let Some(t) = p.gx.trait_methods.get(&method) {
                    if t.loc != function.loc { return Err(invalid); }
                    p.fn_shipped_crate(id).is_some()
                } else {
                    if !p.gx.lang_method_sigs.contains_key(&method) { return Err(invalid); }
                    true
                }
            } else {
                p.fn_shipped_crate(id).is_some()
            };
            if let Some(&at) = scanned.get(i) {
                let location = match function.loc {
                    FnLoc::Item(n) => (n as usize, None),
                    FnLoc::Impl(n, k) => (n as usize, Some(k as usize)),
                    FnLoc::Nested(k) => (usize::MAX, Some(k as usize)),
                    _ => return Err(invalid),
                };
                if at != location || !matches!(class, FnClass::Plain | FnClass::Template) {
                    return Err(invalid);
                }
                if shipped {
                    counts.shipped_scanned += 1;
                } else {
                    counts.provider_scanned += 1;
                    if super::source_function(p, id) { provider.push(id); }
                    else if class == FnClass::Template && matches!(function.loc, FnLoc::Item(_) | FnLoc::Impl(..))
                        && p.gx.fn_templates[i].as_ref().is_some_and(|t| t.transfer.is_some()) {
                        counts.transfers.push(id);
                    }
                }
            } else {
                match class {
                    FnClass::Template if matches!(function.loc, FnLoc::Trait(..))
                        && p.gx.trait_methods.get(&p.fn_defs[i]).is_some_and(|t|
                            t.loc == function.loc && t.def(&p.ast).body.is_some()) => counts.trait_defaults += 1,
                    FnClass::Stub => {}
                    FnClass::Instance if p.gx.instances.get(&id).is_some() => {}
                    FnClass::Closure | FnClass::TemplateClosure
                        if p.gx.closure_fns.get(&id) == Some(&p.fn_defs[i]) => {}
                    _ => return Err(invalid),
                }
            }
            let bucket = if shipped { &mut counts.shipped } else { &mut counts.provider };
            match class {
                FnClass::Plain => bucket.plain += 1,
                FnClass::Template => bucket.templates += 1,
                FnClass::Stub => { bucket.stubs += 1; continue; }
                FnClass::Instance => { bucket.instances += 1; continue; }
                FnClass::Closure | FnClass::TemplateClosure => { bucket.closures += 1; continue; }
            }
            if !shipped && function.is_const { counts.provider_const_fns += 1; }
        }
        if !stubs.is_empty() { return Err(invalid); }
        // Classify provider items once, in declaration order. The same
        // indices drive type slots, trait/impl joins and initializer reads.
        for (index, item) in p.ast.items.iter().enumerate() {
            if p.shipped_crate_at(item.span).is_some() { continue; }
            let slot = u32::try_from(index).map_err(|_| Error::Failed("provider item index overflow"))?;
            counts.provider_declarations += declaration_width(item);
            let list = match &item.kind {
                ast::ItemKind::Struct(_) => {
                    counts.provider_structs += 1;
                    &mut counts.nominals
                }
                ast::ItemKind::Enum(_) => {
                    counts.provider_enums += 1;
                    &mut counts.nominals
                }
                ast::ItemKind::Impl(_) => &mut counts.provider_impls,
                ast::ItemKind::Trait(_) => &mut counts.provider_traits,
                ast::ItemKind::Type(_) => &mut counts.aliases,
                ast::ItemKind::Const(_) => &mut counts.constants,
                _ => continue,
            };
            list.0.push(slot);
        }
        Ok((counts, provider))
    }

    pub(super) fn constant_items(&self) -> &[u32] { &self.constants.0 }

    pub(super) fn transfers(&self) -> &[def::LocalDefId] { &self.transfers }

    /// Only unused, compiler-owned Option/Result templates and their
    /// signature stubs can be absent from the provider's Rust metadata.
    /// Actual dispatch, generated code and other splices still need support.
    pub(super) fn unsupported(&self, p: &check::collect::Program, source: &str, providers: usize)
        -> Option<&'static str>
    {
        let providers = providers + self.transfers.len();
        if self.provider_scanned != providers || self.provider.templates != self.transfers.len()
            || self.provider.stubs != 0 || self.provider.instances != 0 || self.provider.closures != 0 {
            return Some("provider requires generic, nested or generated metadata");
        }
        if p.fns.len() == providers && p.shipped_ranges.is_empty() { return None; }
        if self.shipped_scanned != self.shipped.templates || self.shipped.plain != 0
            || self.shipped.instances != 0 || self.shipped.closures != 0
            || !method_templates_only(p, source) {
            return Some("shipped definitions require additional dependency or code metadata");
        }
        None
    }
}

fn declaration_width(item: &ast::Item) -> usize {
    match &item.kind {
        ast::ItemKind::Impl(imp) => imp.fns.len().max(1),
        _ => 1,
    }
}

fn method_templates_only(p: &check::collect::Program, source: &str) -> bool {
    let [(lo, hi, ty::lang::ShippedCrate::Core)] = p.shipped_ranges.as_slice() else { return false; };
    let start = source.len() + usize::from(!source.ends_with('\n'));
    *lo as usize == start && *hi > *lo && p.ast.lang_methods == (*lo, *hi)
        && p.ast.shipped == p.shipped_ranges && p.std_fns.is_empty()
        && p.ast.items.iter().all(|item| {
            if p.shipped_crate_at(item.span).is_none() { return item.span.hi as usize <= source.len(); }
            item.span.file == diag::FileId(0) && item.span.lo >= *lo && item.span.hi <= *hi
                && matches!(&item.kind, ast::ItemKind::Impl(imp)
                    if !imp.fns.is_empty() && imp.types.is_empty() && imp.consts.is_empty()
                       && imp.fns.iter().all(|f| p.in_lang_methods(f.name_span)))
        })
}

pub(crate) struct NamedDefinition {
    pub name: String,
    pub name_span: diag::Span,
    pub span: diag::Span,
}

/// Type declarations whose metadata is fully represented for this generation.
pub(crate) enum Types {
    Family(Family),
    Items { modules: Modules, traits: Vec<Trait>, aliases: Vec<Alias>, records: Vec<Record>, templates: Vec<Template>, constants: Vec<Constant>, reexports: Vec<Reexport> },
}

/// Original resolver identities and source snapshots. No second scan, path
/// reconstruction or file read may change the universe being serialized.
#[derive(Default)]
pub(crate) struct Modules {
    pub declarations: Vec<(u32, NamedDefinition, bool)>,
    pub sources: diag::SourceMap,
    members: BTreeMap<def::DefId, (u32, String)>,
}

impl Types {
    pub(crate) fn modules(&self) -> Option<&Modules> {
        match self { Self::Items { modules, .. } => Some(modules), _ => None }
    }
    fn item_count(&self) -> usize {
        match self {
            Self::Family(family) => 2 + usize::from(family.implementation.is_some()),
            Self::Items { aliases, records, constants, templates, traits, .. } =>
                aliases.len() + records.len() + constants.len() + templates.len()
                    + traits.iter().map(|t| 1 + if t.methods.is_empty() { t.implementations.len() } else { 0 }).sum::<usize>(),
        }
    }
}

/// The signature and transfer come from the same checked template. No
/// AST body or lowered local number crosses the crate boundary.
pub(crate) struct Template {
    /// Prefix of the checked substitution owned by the enclosing impl.
    pub inherited: usize,
    pub implementation: Option<(String, diag::Span)>,
    pub id: def::DiskDefId,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub parameters: Vec<NamedDefinition>,
    pub inputs: Vec<(String, diag::Span, FieldType)>,
    pub output: FieldType,
    pub result_span: diag::Span,
    pub projected: bool,
    pub moves: Vec<u32>,
}

fn complete_template(
    p: &check::collect::Program, map: &diag::SourceMap, id: def::LocalDefId,
    slots: &BTreeMap<def::DefId, u32>, records: &[Record],
) -> Result<Template, Error> {
    use check::generics::Transfer;
    let unsupported = || Error::Unintegrated("unrepresented generic callable signature or transfer");
    let mismatch = || Error::Failed("generic function identity differs from its checked body");
    let info = p.fn_info(id);
    use check::collect::FnLoc;
    let f = p.fn_def(id);
    let mut parameters = Vec::new();
    let mut self_ty = None;
    let (item, implementation, span, attrs) = match info.loc {
        FnLoc::Item(i) => {
            let item = &p.ast.items[i as usize];
            if item.vis != f.vis || p.def_id(id).hash != def::free_fn_hash(p.stable_crate, &[], p.interner.get(f.name)) {
                return Err(mismatch());
            }
            (item, None, item.span, &item.attrs)
        }
        FnLoc::Impl(i, k) => {
            let item = &p.ast.items[i as usize];
            let ast::ItemKind::Impl(imp) = &item.kind else { return Err(mismatch()); };
            let owner = info.owner.ok_or_else(unsupported)?;
            let nominal = p.def_of_adt(owner);
            let slot = *slots.get(&nominal).ok_or_else(unsupported)? as usize;
            let record = records.get(slot).ok_or_else(mismatch)?;
            if imp.trait_ref.is_some() || imp.is_unsafe || imp.is_negative || imp.in_body
                || !item.attrs.is_empty() || !imp.inner_attrs.is_empty()
                || !imp.where_clause.preds.is_empty() || !imp.consts.is_empty() || !imp.types.is_empty()
                || imp.generics.params.len() != record.parameters.len() || record.variants.is_some() || record.definition.span.file != item.span.file
                || !p.methods.get(&(owner, f.name)).is_some_and(|list| list.as_slice() == [id]) {
                return Err(unsupported());
            }
            // Join the checked impl head, not its spelling. Positional
            // identity permits renamed parameters but excludes e.g. a
            // specialized Grant<u64> or a swapped Pair<B, A>.
            let (pattern, env) = p.gx.inherent_self_pats.get(&id).ok_or_else(mismatch)?;
            let ty::TyKind::Adt(subject, args) = p.tys.kind(*pattern) else { return Err(unsupported()); };
            let args = p.tys.args(args);
            if subject != nominal || args.len() != record.parameters.len()
                || !args.iter().enumerate().all(|(slot, arg)| arg.as_ty().is_some_and(|t|
                    matches!(p.tys.kind(t), ty::TyKind::Param(index) if index.0 as usize == slot))) {
                return Err(unsupported());
            }
            self_ty = Some(*pattern);
            parameters = type_parameters(p, &imp.generics, env)?;
            // The collector disambiguates method paths per (header, name)
            // across impl blocks. The parent DefId, in contrast, has a
            // per-header block ordinal. Check both original table entries.
            let method = p.defs.get(p.def_id(id)).ok_or_else(mismatch)?;
            let parent = method.parent.ok_or_else(mismatch)?;
            if method.kind != ty::defs::DefKind::Method || method.name != f.name || method.span != f.name_span
                || method.generics.parent != Some(parent) || p.local_def(p.def_id(id).hash) != Some(id)
                || record.id != nominal || imp.fns.get(k as usize).is_none_or(|method| method.name != f.name)
                || parent.krate != p.krate || p.defs.get(parent).is_none_or(|data| data.span != imp.span) {
                return Err(mismatch());
            }
            let span = diag::Span { hi: p.ast.block(f.body.ok_or_else(unsupported)?).span.hi, ..f.name_span };
            (item, Some((record.definition.name.clone(), item.span)), span, &f.attrs)
        }
        _ => return Err(mismatch()),
    };
    let checked = p.gx.fn_templates[id.0 as usize].as_ref().ok_or_else(mismatch)?;
    // The resolver's display symbol includes the defining path. The
    // DefKey stores the leaf and its parent separately. Reconcile them
    // with the module binding below, independently of any reexport.
    let inherited = parameters.len();
    let name = transfer_leaf(p, f.name);
    if f.name_span.file != item.span.file || f.name_span.ctxt != diag::CtxtId::ROOT
        || map.text(item.span.file).and_then(|s| s.get(f.name_span.lo as usize..f.name_span.hi as usize)) != Some(name)
        || f.vis != ast::Vis::Public || !snake_case(name)
        || f.qual != Default::default() || f.is_test || f.variadic || f.body.is_none()
        || !f.where_clause.preds.is_empty() || !(1..=16).contains(&checked.generics.params.len()) {
        return Err(unsupported());
    }
    if p.def_id(id).krate != p.krate || p.fn_info(id).name != f.name
        || checked.generics.params.len() != inherited + f.generics.params.len() || f.params.len() + usize::from(f.self_param.is_some()) != info.params.len() {
        return Err(mismatch());
    }
    let docs = attrs.iter().map(|attr| doc_comment(p, map, item.span.file, attr)).collect::<Result<_, _>>()?;
    // Other declarations may read imports. This transfer can mention only
    // local record slots, its own parameters and structural/scalar types.
    // record_field resolves every nested nominal by its checked DefId.
    let (parent, own) = checked.generics.params.split_at(inherited);
    if !parent.iter().zip(&parameters).all(|(a, b)| p.interner.get(a.name) == b.name && matches!(a.kind, ty::ParamKind::Type)) {
        return Err(mismatch());
    }
    parameters.extend(type_parameter_slice(p, &f.generics, own)?);
    let mut used = BTreeSet::new();
    let mut inputs = Vec::with_capacity(info.params.len());
    let mut params = info.params.iter();
    if let Some(this) = &f.self_param {
        if this.kind != ast::SelfKind::Value || this.mutable || this.lifetime.is_some() || this.ty.is_some()
            || !this.attrs.is_empty() || this.span.hi.saturating_sub(this.span.lo) < 4 {
            return Err(unsupported());
        }
        let ty = *params.next().ok_or_else(mismatch)?;
        if implementation.is_none() || Some(ty) != self_ty {
            return Err(mismatch());
        }
        let token = diag::Span { lo: this.span.hi - 4, ..this.span };
        inputs.push(("self".into(), token, record_field(p, ty, slots, parameters.len(), &mut used, 0)?));
    }
    for (arg, &t) in f.params.iter().zip(params) {
        let ident = p.interner.get(arg.name);
        if arg.mutable || arg.pat.is_some() || !arg.attrs.is_empty() || !snake_case(ident) {
            return Err(unsupported());
        }
        let span = diag::Span { hi: arg.span.lo + ident.len() as u32, ..arg.span };
        if span.hi > arg.span.hi || map.text(span.file).and_then(|s| s.get(span.lo as usize..span.hi as usize)) != Some(ident) {
            return Err(mismatch());
        }
        let ty = record_field(p, t, slots, parameters.len(), &mut used, 0)?;
        inputs.push((ident.into(), span, ty));
    }
    let output = record_field(p, info.ret, slots, parameters.len(), &mut used, 0)?;
    let moves = match (checked.transfer.as_deref(), &output) {
        (Some(Transfer::Fields(slots)), _) if f.self_param.is_some() && inputs.len() == 1 => slots.clone(),
        (Some(Transfer::Argument(0)), _) if inputs.len() == 1 && inputs[0].2 == output => vec![0],
        (Some(Transfer::Tuple(args)), FieldType::Tuple(fields))
            if fields.len() == args.len() && args.len() == inputs.len() => args.clone(),
        (Some(Transfer::Array(args)), FieldType::Array(_, count))
            if *count == args.len() as u64 && args.len() == inputs.len() => args.clone(),
        (Some(Transfer::Record(owner, args)), FieldType::Record(slot, _))
            if slots.get(owner) == Some(slot) && args.len() == inputs.len() => args.clone(),
        _ => return Err(mismatch()),
    };
    if used.len() != parameters.len() { return Err(unsupported()); }
    Ok(Template {
        id: p.disk_id(id), implementation, inherited, definition: NamedDefinition { name: name.into(), name_span: f.name_span, span },
        projected: matches!(checked.transfer.as_deref(), Some(Transfer::Fields(_))),
        docs, parameters, inputs, output, result_span: p.ast.ty_span(f.ret.ok_or_else(unsupported)?), moves,
    })
}

/// The collector has already type-checked and evaluated the initializer.
/// Store its checked primitive value, never a textual reconstruction.
pub(crate) struct Constant {
    pub public: bool,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub ty: ScalarType,
    pub bits: ConstantBits,
    pub value_span: diag::Span,
    pub type_span: diag::Span,
}

pub(crate) struct Alias {
    pub public: bool,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub ty: ScalarType,
}

pub(crate) struct Reexport {
    pub definition: NamedDefinition,
    pub target: ExportTarget,
}

pub(crate) enum ExportTarget {
    Function(def::DiskDefId),
    Constant(usize),
    Record(usize),
    Alias(usize),
    ImportedItem(def::DiskDefId),
}

pub(crate) struct EnumVariant {
    pub constructor: Option<StructCtor>,
    pub fields: Vec<RecordField>,
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
}

/// A declaration slot is shared by records, enums and all fields naming
/// them. For an enum the variants are stored in discriminant order.
pub(crate) struct Record {
    pub layout: RecordLayout,
    pub must_use: Option<diag::Span>,
    pub constructor: Option<StructCtor>,
    pub variants: Option<Vec<EnumVariant>>,
    pub id: def::DefId,
    pub definition: NamedDefinition,
    pub parameters: Vec<NamedDefinition>,
    pub docs: Vec<DocComment>,
    pub fields: Vec<RecordField>,
}

pub(crate) struct RecordField {
    pub definition: NamedDefinition,
    pub docs: Vec<DocComment>,
    pub public: bool,
    pub ty: FieldType,
}

pub(crate) struct Family {
    pub receiver: NamedDefinition,
    pub family: NamedDefinition,
    pub item: NamedDefinition,
    pub lifetime: NamedDefinition,
    pub implementation: Option<FamilyImplementation>,
}

pub(crate) struct FamilyImplementation {
    pub span: diag::Span,
    pub item: NamedDefinition,
    pub lifetime: NamedDefinition,
    pub receiver_outlives: Option<diag::Span>,
    pub referent: ProjectionReferent,
}

fn has_bare_carriage_return(source: &str) -> bool {
    let bytes = source.as_bytes();
    bytes.iter().enumerate().any(|(at, &byte)| byte == b'\r' && bytes.get(at + 1) != Some(&b'\n'))
}

/// Validate the retained attributes before publishing metadata. In
/// particular an extra lint attribute must never switch std to core.
pub(crate) fn standard_library(p: &check::collect::Program) -> Result<bool, Error> {
    use crate::lexer::{Delim, Tok, TokenTree};
    let mut standard = true;
    for attr in &p.ast.inner_attrs {
        let [segment] = attr.path.as_slice() else { return Err(Error::Unintegrated("qualified crate attribute")); };
        match (p.interner.get(segment.name), &attr.input) {
            ("no_std", ast::AttrInput::None) if standard => standard = false,
            ("doc", ast::AttrInput::List(Delim::Bracket, trees))
                if matches!(trees.as_slice(), [TokenTree::Token(eq), TokenTree::Token(value)]
                    if eq.tok == Tok::Eq && matches!(value.tok, Tok::DocStr(_) | Tok::Str(..))) => {}
            ("deny" | "forbid", ast::AttrInput::List(Delim::Paren, trees))
                if matches!(trees.as_slice(), [TokenTree::Token(t)] if matches!(t.tok, Tok::Ident(s, _) if p.interner.get(s) == "unsafe_code")) => {}
            _ => return Err(Error::Unintegrated("crate lint or prelude policy")),
        }
    }
    Ok(standard)
}

fn scalar_bits(ty: ScalarType, value: &ty::consteval::ConstValue) -> Option<u64> {
    use ty::consteval::ConstValue;
    match (ty, value) {
        (ScalarType::Integer(kind), ConstValue::Int(n)) if kind.bits() <= 64
            && ty::consteval::truncate_to_int(*n, kind) == *n =>
            Some(*n as u64 & (u64::MAX >> (64 - kind.bits()))),
        (ScalarType::Char, ConstValue::Char(c)) => Some(*c as u64),
        (ScalarType::Bool, ConstValue::Bool(b)) => Some(u64::from(*b)),
        _ => None,
    }
}

pub(super) fn checked_constant(
    kind: ty::TyKind, value: &ty::consteval::ConstValue,
) -> Option<ExpressionResolution> {
    let ty = scalar_type(kind).ok()?;
    Some(ExpressionResolution::Constant(ty, scalar_bits(ty, value)?))
}

/// Purity covers runtime operations in the checked bodies. Immutable,
/// already-evaluated scalar inputs induce no loads or destructors. Do not
/// use this result to certify the evaluator or any code it did not run.
pub(crate) fn constant_inputs(p: &check::collect::Program) -> Option<(usize, usize)> {
    if p.consts.len() != p.const_defs.len() { return None; }
    let mut local = 0;
    for (item, id) in p.consts.iter().zip(&p.const_defs) {
        if item.qualif != ty::constqual::Qualif::NONE { return None; }
        let ty = scalar_type(p.tys.kind(item.ty)).ok()?;
        scalar_bits(ty, &item.value)?;
        if id.krate == p.krate {
            local += 1;
        } else if !p.imported_crates.contains_key(&id.krate) {
            return None;
        }
    }
    Some((local, p.consts.len() - local))
}

/// Required method over the trait's checked Self parameter.
pub(crate) struct TraitMethod {
    pub input: InputType<()>,
    pub definition: NamedDefinition,
    pub receiver: diag::Span,
    pub result: ScalarType,
}

pub(crate) struct Trait {
    pub methods: Vec<TraitMethod>,
    pub definition: NamedDefinition,
    pub implementations: Vec<(TraitSubject<ScalarType>, diag::Span)>,
}

fn complete_traits(inventory: &Inventory, p: &check::collect::Program, slots: &BTreeMap<def::DefId, u32>) -> Result<Vec<Trait>, Error> {
    let mut traits = Vec::new();
    let unsupported = || Error::Unintegrated("trait with additional bounds, methods or implementation metadata");
    let invalid = || Error::Failed("local trait or implementation lost its checked identity");
    let mut impls = BTreeMap::new();
    for item in inventory.provider_impls.items(p) {
        let ast::ItemKind::Impl(imp) = &item.kind else { return Err(invalid()); };
        if imp.trait_ref.is_some() && impls.insert((imp.span.file.0, imp.span.lo), (item, imp)).is_some() {
            return Err(invalid());
        }
    }
    for item in inventory.provider_traits.items(p) {
        let ast::ItemKind::Trait(t) = &item.kind else { return Err(invalid()); };
        if item.span.file.0 != 0 || item.vis != ast::Vis::Public || !item.attrs.is_empty()
            || !t.inner_attrs.is_empty() || t.is_unsafe || t.is_auto || !t.generics.params.is_empty()
            || !t.where_clause.preds.is_empty() || !t.bounds.is_empty()
            || !t.consts.is_empty() || !t.types.is_empty() {
            return Err(unsupported());
        }
        let id = *p.gx.trait_names.get(&t.name).ok_or_else(invalid)?;
        let checked = p.gx.index.trait_record(id).ok_or_else(invalid)?;
        if id.krate != p.krate || !checked.local || checked.name != t.name || checked.span != t.span
            || checked.methods.len() != t.fns.len() || !checked.assoc_items.is_empty() { return Err(invalid()); }
        let mut methods = Vec::new();
        for written in &t.fns {
            let def = checked.method_by_name(written.name).ok_or_else(invalid)?;
            let template = p.gx.trait_methods.get(&def).ok_or_else(invalid)?;
            let this = written.self_param.as_ref().ok_or_else(unsupported)?;
            if template.def(&p.ast).name_span != written.name_span || template.name != written.name
                || template.self_kind != Some(this.kind) || template.params.len() != 1
                || this.span.hi.saturating_sub(this.span.lo) < 4
                || this.mutable || this.lifetime.is_some() || this.ty.is_some() || !this.attrs.is_empty()
                || written.qual != ast::FnQual::default() || written.body.is_some() || written.variadic
                || !written.attrs.is_empty() || !written.generics.params.is_empty() || !written.params.is_empty()
                || !written.where_clause.preds.is_empty() || written.vis != ast::Vis::Private {
                return Err(unsupported());
            }
            let (base, input) = match (this.kind, p.tys.kind(template.params[0])) {
                (ast::SelfKind::Value, kind) => (kind, InputType::Value(())),
                (kind @ (ast::SelfKind::Ref | ast::SelfKind::RefMut), ty::TyKind::Ref(_, m, inner))
                    if m.is_mut() == (kind == ast::SelfKind::RefMut) =>
                    (p.tys.kind(inner), InputType::Borrow { referent: (), mutable: m.is_mut() }),
                _ => return Err(unsupported()),
            };
            if !matches!(base, ty::TyKind::Param(ty::ParamId(0))) { return Err(invalid()); }
            let end = p.ast.ty_span(written.ret.ok_or_else(unsupported)?);
            methods.push(TraitMethod {
                input,
                definition: NamedDefinition { name: p.interner.get(written.name).into(), name_span: written.name_span,
                    span: diag::Span { hi: end.hi, ..written.name_span } },
                receiver: diag::Span { lo: this.span.hi - 4, ..this.span }, result: scalar_type(p.tys.kind(template.ret))?,
            });
        }
        let mut implementations = Vec::new();
        for &index in p.gx.index.impls_of_trait(id) {
            let rec = p.gx.index.peek(index);
            let Some((owner, imp)) = impls.remove(&(rec.span.file.0, rec.span.lo)) else { return Err(unsupported()); };
            if !rec.local || rec.def.krate != p.krate || rec.trait_def != id || rec.span != imp.span
                || !owner.attrs.is_empty() || !imp.inner_attrs.is_empty() || imp.is_unsafe || imp.is_negative
                || imp.in_body || !imp.where_clause.preds.is_empty() || !imp.generics.params.is_empty()
                || imp.fns.len() != methods.len() || !imp.types.is_empty() || !imp.consts.is_empty()
                || rec.items.len() != methods.len() || rec.blanket.is_some() || !rec.generics.params.is_empty()
                || rec.span.file.0 != 0 { return Err(unsupported()); }
            for method in &imp.fns {
                if !rec.items.iter().any(|&def| p.local_def(def.hash).is_some_and(|local|
                    p.def_id(local) == def && p.fn_def(local).name_span == method.name_span))
                    || checked.method_by_name(method.name).is_none() {
                    return Err(invalid());
                }
            }
            let subject = match p.tys.kind(rec.self_ty(&p.tys)) {
                ty::TyKind::Adt(adt, ty::EMPTY_ARGS) => TraitSubject::Record(*slots.get(&adt).ok_or_else(unsupported)?),
                kind => TraitSubject::Scalar(scalar_type(kind)?),
            };
            implementations.push((subject, owner.span));
        }
        traits.push(Trait { definition: NamedDefinition { name: source_name(p, t.name).into(),
            name_span: t.name_span, span: item.span }, methods, implementations });
    }
    if !impls.is_empty() { return Err(unsupported()); }
    Ok(traits)
}

pub(crate) fn complete_types(
    inventory: &Inventory, p: &check::collect::Program, map: &diag::SourceMap, source: &str,
) -> Result<Option<Types>, Error> {
    if !p.gx.generic_associated.is_empty() {
        return complete_family(p, map, source).map(Types::Family).map(Some);
    }
    // Assign slots before checking fields. A field can refer to a record
    // declared later, and the checked DefId (not its spelling) selects it.
    let mut slots = BTreeMap::new();
    for (slot, item) in inventory.nominals.items(p).enumerate() {
        let name = match &item.kind {
            ast::ItemKind::Struct(record) => record.name,
            ast::ItemKind::Enum(enumeration) => enumeration.name,
            _ => return Err(Error::Failed("nominal declaration changed kind")),
        };
        let id = p.type_names.get(&name).ok_or(Error::Failed("missing checked nominal type"))?;
        let definition = p.def_of_adt(*id);
        if definition.krate != p.krate {
            return Err(Error::Failed("provider declaration resolves to a foreign record"));
        }
        if slots.insert(definition, slot as u32).is_some() {
            return Err(Error::Failed("duplicate checked nominal type"));
        }
    }
    let records = inventory.nominals.items(p).map(|item| match &item.kind {
        ast::ItemKind::Struct(record) => complete_record(p, map, item, record, &slots),
        ast::ItemKind::Enum(enumeration) => complete_enum(p, map, item, enumeration, &slots),
        _ => unreachable!(),
    }).collect::<Result<Vec<_>, _>>()?;
    let mut aliases = Vec::new();
    let mut alias_slots = BTreeMap::new();
    for item in inventory.aliases.items(p) {
        let ast::ItemKind::Type(alias) = &item.kind else { return Err(Error::Failed("alias declaration changed kind")); };
        let unsupported = Error::Unintegrated("unrepresented type alias, bounds or visibility");
        let mismatch = || Error::Failed("type alias differs from checked binding");
        // Primitive shadows are disambiguated by the resolver (e.g. crate$u64).
        // Join the checked identity using that key but publish its source name.
        let tables = p.resolved.as_ref().ok_or_else(mismatch)?;
        let flat = p.interner.get(alias.name);
        let name = source_name(p, alias.name);
        if item.span.file.0 != 0 || !matches!(item.vis, ast::Vis::Public | ast::Vis::Private)
            || !alias.generics.params.is_empty() || !alias.where_clause.preds.is_empty() {
            return Err(unsupported);
        }
        let id = def::DefId { krate: p.krate, hash: def::item_hash(p.stable_crate, &[], def::DefKind::TypeAlias, flat, 0) };
        let data = p.defs.get(id).ok_or_else(mismatch)?;
        let ty = *p.aliases.get(&alias.name).ok_or_else(mismatch)?;
        let info = tables.def_info.get(&id).ok_or_else(mismatch)?;
        if info.module != ty::defs::ROOT_MODULE || info.flat != alias.name
            || !matches!(info.kind, crate::resolve::imports::ResKind::Alias)
            || matches!(info.vis, VisKind::Pub) != (item.vis == ast::Vis::Public)
            || data.kind != ty::defs::DefKind::TypeAlias || data.name != alias.name
            || alias_slots.insert(id, aliases.len()).is_some() { return Err(mismatch()); }
        let mut docs = Vec::new();
        let mut allow_lower = false;
        for attr in &item.attrs {
            if single_word_attribute(p, attr, alias.name_span.ctxt, "allow", "non_camel_case_types") {
                allow_lower = true;
            } else {
                docs.push(doc_comment(p, map, item.span.file, attr)?);
            }
        }
        if !(allow_lower || name.starts_with(|c: char| c.is_ascii_uppercase())) { return Err(unsupported); }
        aliases.push(Alias {
            public: item.vis == ast::Vis::Public, docs, ty: scalar_type(p.tys.kind(ty))?,
            definition: NamedDefinition { name: name.into(), name_span: alias.name_span, span: item.span },
        });
    }
    let templates = inventory.transfers.iter().map(|&id| complete_template(p, map, id, &slots, &records))
        .collect::<Result<Vec<_>, _>>()?;
    let mut constants = Vec::new();
    let mut constant_slots = BTreeMap::new();
    let unsupported = Error::Unintegrated("unrepresented constant declaration or initializer");
    let mismatch = || Error::Failed("checked constant identity changed");
    for item in inventory.constants.items(p) {
        let ast::ItemKind::Const(c) = &item.kind else { return Err(mismatch()); };
        let (Some(name), Some(value)) = (c.name, c.value) else { return Err(unsupported); };
        let file = c.name_span.file;
        let Some(text) = map.text(file).and_then(|src| src.get(c.name_span.lo as usize..c.name_span.hi as usize))
            else { return Err(unsupported); };
        if item.span.file != file || c.name_span.ctxt != diag::CtxtId::ROOT
            || file.0 == 0 && text != p.interner.get(name)
            || !matches!(item.vis, ast::Vis::Public | ast::Vis::Private)
            || !text.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        { return Err(unsupported); }
        let index = *p.const_names.get(&name).ok_or_else(mismatch)? as usize;
        let checked = p.consts.get(index).ok_or_else(mismatch)?;
        let id = p.const_defs.get(index).ok_or_else(mismatch)?;
        if id.krate != p.krate || checked.name != name
            || id.hash != def::item_hash(p.stable_crate, &[], def::DefKind::Const, p.interner.get(name), 0)
            || constant_slots.insert(*id, constants.len()).is_some()
            || checked.qualif != ty::constqual::Qualif::NONE {
            return Err(mismatch());
        }
        let (ty, bits) = match p.tys.kind(checked.ty) {
            ty::TyKind::Array(element, length) => {
                use ty::consteval::ConstValue;
                let ty = scalar_type(p.tys.kind(element))?;
                let ty::ConstKind::Int(n) = p.tys.const_kind(length) else { return Err(unsupported); };
                if n > MAX_CONSTANT_ELEMENTS as u128 { return Err(unsupported); }
                let items = match &checked.value {
                    ConstValue::Aggregate(values) if values.len() == n as usize => values.iter()
                        .map(|v| scalar_bits(ty, v).ok_or_else(mismatch)).collect::<Result<Vec<_>, _>>()?,
                    ConstValue::Repeat(value, count) if u128::from(*count) == n =>
                        vec![scalar_bits(ty, value).ok_or_else(mismatch)?; n as usize],
                    _ => return Err(unsupported),
                };
                (ty, ConstantBits::Array(items.into()))
            }
            kind => {
                let ty = scalar_type(kind)?;
                let Some(bits) = scalar_bits(ty, &checked.value) else { return Err(unsupported); };
                (ty, ConstantBits::Scalar(bits))
            }
        };
        let docs = item.attrs.iter().map(|attr| doc_comment(p, map, file, attr)).collect::<Result<_, _>>()?;
        constants.push(Constant {
            public: item.vis == ast::Vis::Public, docs,
            definition: NamedDefinition { name: text.into(), name_span: c.name_span, span: item.span },
            ty, bits, value_span: p.ast.expr_span(value), type_span: p.ast.ty_span(c.ty),
        });
    }
    // Validate the public surface even for a function-only library. Use
    // the final binding for identity and the use tree only for its span.
    let mut reexports = Vec::new();
    use crate::resolve::imports::{BindState, Target, VisKind};
    let root = ty::defs::ROOT_MODULE;
    let Some(tables) = p.resolved.as_ref() else {
        if aliases.is_empty() && templates.is_empty() && records.is_empty() && constants.is_empty() { return Ok(None); }
        return Err(Error::Failed("missing record resolver tables"));
    };
    const UNSUPPORTED: Error = Error::Unintegrated("unrepresented module or reexport");
    let mut modules = Modules::default();
    // A file module owns a distinct namespace in both the native resolver
    // and Rust metadata, even if every public child is also reexported.
    if map.file_count() > 1 {
        if !p.shipped_ranges.is_empty() {
            return Err(UNSUPPORTED);
        }
        modules.sources = map.clone();
        let mut seen = BTreeSet::new();
        for (i, module) in tables.modules.iter().enumerate() {
            if module.krate_root != root || module.parent.is_none() { continue; }
            let token = module.name_span.ok_or(UNSUPPORTED)?;
            let name = p.interner.get(module.name);
            if module.parent != Some(root) || !matches!(module.vis, VisKind::Priv | VisKind::Pub)
                || module.macro_use || module.span.file != diag::FileId(0)
                || token.file != module.span.file || token.ctxt != diag::CtxtId::ROOT
                || source.get(token.lo as usize..token.hi as usize) != Some(name)
                || !snake_case(name) { return Err(UNSUPPORTED); }
            let mut file = None;
            for bindings in &tables.maps[i] {
                for (&original, binding) in bindings {
                    let BindState::One(binding) = binding else { return Err(UNSUPPORTED); };
                    let Target::Def(id) = binding.target else { return Err(UNSUPPORTED); };
                    let info = tables.def_info.get(&id).ok_or(UNSUPPORTED)?;
                    if info.module.0 as usize != i || id.krate != p.krate { return Err(UNSUPPORTED); }
                    use crate::resolve::imports::ResKind;
                    let span = match info.kind {
                        ResKind::Fn => {
                            let f = p.local_def(id.hash).filter(|&f| p.def_id(f) == id).ok_or(UNSUPPORTED)?;
                            p.fn_def(f).name_span
                        }
                        ResKind::Adt => {
                            let r = &records[*slots.get(&id).ok_or(UNSUPPORTED)? as usize];
                            if r.definition.name != p.interner.get(original)
                                || !matches!(info.vis, VisKind::Pub) { return Err(UNSUPPORTED); }
                            r.definition.name_span
                        }
                        ResKind::Const => {
                            let c = &constants[*constant_slots.get(&id).ok_or(UNSUPPORTED)?];
                            if c.definition.name != p.interner.get(original)
                                || c.public != matches!(info.vis, VisKind::Pub) { return Err(UNSUPPORTED); }
                            c.definition.name_span
                        }
                        _ => return Err(UNSUPPORTED),
                    };
                    if span.file.0 == 0 || file.replace(span.file).is_some_and(|prior| prior != span.file)
                        || modules.members.insert(id, (span.file.0 - 1, p.interner.get(original).into())).is_some() {
                        return Err(UNSUPPORTED);
                    }
                }
            }
            let file = file.ok_or(UNSUPPORTED)?;
            if !seen.insert(file.0) || map.text(file).is_none_or(has_bare_carriage_return)
                || !std::path::Path::new(map.path(file)).is_absolute() { return Err(UNSUPPORTED); }
            modules.declarations.push((file.0, NamedDefinition {
                name: name.into(), name_span: token, span: diag::Span { hi: token.hi, ..module.span },
            }, matches!(module.vis, VisKind::Pub)));
        }
        modules.declarations.sort_unstable_by_key(|(file, ..)| *file);
        if seen.len() + 1 != map.file_count() { return Err(UNSUPPORTED); }
        for record in &records {
            if modules.members.get(&record.id).map(|m| m.0) != record.definition.span.file.0.checked_sub(1) {
                return Err(UNSUPPORTED);
            }
        }
        for (&id, template) in inventory.transfers.iter().zip(&templates) {
            if template.implementation.is_some() { continue; } // The impl shares the checked owner’s module.
            let member = modules.members.get(&p.def_id(id));
            if member.map(|m| m.0) != template.definition.span.file.0.checked_sub(1)
                || member.is_some_and(|m| m.1 != template.definition.name) {
                return Err(UNSUPPORTED);
            }
        }
        for (id, &slot) in &constant_slots {
            let file = constants[slot].definition.span.file.0;
            if modules.members.get(id).map(|m| m.0) != file.checked_sub(1) { return Err(UNSUPPORTED); }
        }
    }
    let mut origins = BTreeMap::new();
    for &(module, name, span) in &tables.public_imports {
        if module != root || origins.insert(name, span).is_some() { return Err(UNSUPPORTED); }
    }
    if tables.std_aliases.iter().any(|(&(module, _, _), (vis, _))| module == root && matches!(vis, VisKind::Pub)) {
        return Err(UNSUPPORTED);
    }
    for bindings in &tables.maps[root.0 as usize] {
        for (&name, binding) in bindings {
            let BindState::One(binding) = binding else { return Err(UNSUPPORTED); };
            if !matches!(binding.vis, VisKind::Pub) { continue; }
            if let Target::Module(id) = binding.target {
                let module = tables.modules.get(id.0 as usize).ok_or(UNSUPPORTED)?;
                if module.parent != Some(root) || module.name != name || !matches!(module.vis, VisKind::Pub)
                    || !modules.declarations.iter().any(|(_, item, public)| *public && item.name == p.interner.get(name)) {
                    return Err(UNSUPPORTED);
                }
                continue;
            }
            let Target::Def(id) = binding.target else { return Err(UNSUPPORTED); };
            let Some(info) = tables.def_info.get(&id) else { return Err(UNSUPPORTED); };
            if id.krate == p.krate {
                if info.module != root {
                    if !modules.members.contains_key(&id) { return Err(UNSUPPORTED); }
                } else if info.flat == name || tables.display_names.get(&info.flat) == Some(&name) { continue; }
            }
            let Some(span) = origins.remove(&name) else { return Err(UNSUPPORTED); };
            let text = p.interner.get(name);
            let Some(lo) = span.hi.checked_sub(text.len() as u32) else { return Err(UNSUPPORTED); };
            if span.file != diag::FileId(0) || span.ctxt != diag::CtxtId::ROOT || lo < span.lo
                || source.get(lo as usize..span.hi as usize) != Some(text)
                || !matches!(info.vis, VisKind::Pub) || binding.rank != 2 {
                return Err(UNSUPPORTED);
            }
            let target = if id.krate != p.krate {
                let Some(&krate) = p.imported_crates.get(&id.krate) else { return Err(UNSUPPORTED); };
                use crate::resolve::imports::ResKind;
                match info.kind {
                    ResKind::Const if p.const_by_def(id).is_some() => {}
                    ResKind::Fn if p.native_fn(id).is_some() => {}
                    ResKind::Adt | ResKind::Alias if p.defs.get(id).is_some() => {}
                    _ => return Err(UNSUPPORTED),
                }
                ExportTarget::ImportedItem(def::DiskDefId { krate, hash: id.hash })
            } else if let Some(&slot) = alias_slots.get(&id) {
                ExportTarget::Alias(slot)
            } else if let Some(&slot) = slots.get(&id) {
                ExportTarget::Record(slot as usize)
            } else if let Some(local) = p.local_def(id.hash).filter(|&f| p.def_id(f) == id) {
                ExportTarget::Function(p.disk_id(local))
            } else if let Some(&slot) = constant_slots.get(&id) {
                ExportTarget::Constant(slot)
            } else {
                return Err(UNSUPPORTED);
            };
            let definition = NamedDefinition { name: text.into(), name_span: diag::Span { lo, ..span }, span };
            reexports.push(Reexport { definition, target });
        }
    }
    if !origins.is_empty() { return Err(UNSUPPORTED); }
    let traits = if !inventory.provider_traits.0.is_empty() { complete_traits(inventory, p, &slots)? } else { Vec::new() };
    if traits.is_empty() && aliases.is_empty() && templates.is_empty() && modules.declarations.is_empty() && records.is_empty() && constants.is_empty() && reexports.is_empty() { return Ok(None); }
    reexports.sort_by_key(|item| item.definition.span.lo);
    Ok(Some(Types::Items { modules, traits, aliases, records, templates, constants, reexports }))
}

/// Join the original field tokens and visibility to the exact resolved ADT.
/// The type always comes from the collected field, never its spelling.
fn complete_enum(
    p: &check::collect::Program, map: &diag::SourceMap, item: &ast::Item, source: &ast::EnumDef,
    slots: &BTreeMap<def::DefId, u32>,
) -> Result<Record, Error> {
    use crate::resolve::imports::VisKind;
    let unsupported = Error::Unintegrated("enum has unrepresented discriminants, fields or additional obligations");
    let mismatch = || Error::Failed("enum differs from its checked variants or module");
    let token = source.name_span;
    let file = token.file;
    let Some(name) = map.text(file).and_then(|s| s.get(token.lo as usize..token.hi as usize))
        else { return Err(unsupported); };
    let nominal = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase()) && s.bytes().all(|c| c.is_ascii_alphanumeric());
    if token.ctxt != diag::CtxtId::ROOT || file != item.span.file || !nominal(name) || item.vis != ast::Vis::Public
        || source.generics.params.len() > 16 || !source.where_clause.preds.is_empty() || !source.derives.is_empty() {
        return Err(unsupported);
    }
    let &id = p.type_names.get(&source.name).ok_or_else(mismatch)?;
    let def = p.def_of_adt(id);
    let adt = p.adt(id);
    let tables = p.resolved.as_ref().ok_or_else(mismatch)?;
    let info = tables.def_info.get(&def).ok_or_else(mismatch)?;
    if def.krate != p.krate || p.adt_by_def(def) != Some(id) || !adt.is_enum || adt.name != source.name
        || !matches!(info.vis, VisKind::Pub) || info.flat != source.name
        || (info.module == ty::defs::ROOT_MODULE) != (file.0 == 0)
        || file.0 == 0 && name != p.interner.get(tables.display_names.get(&info.flat).copied().unwrap_or(info.flat))
        || adt.variants.len() != source.variants.len()
        || tables.variants.get(&def).is_none_or(|vs| vs.iter().copied().ne(source.variants.iter().map(|v| v.name))) {
        return Err(mismatch());
    }
    if adt.non_exhaustive || adt.repr != ty::layout::Repr::default() || p.drop_adts.contains(&id) {
        return Err(unsupported);
    }
    let (docs, must_use) = nominal_attributes(p, map, item, file)?;
    let parameters = type_parameters(p, &source.generics, &p.gx.adt_generics[id.0 as usize])?;
    let mut used = BTreeSet::new();
    let mut variants = Vec::with_capacity(source.variants.len());
    for (slot, (v, checked)) in source.variants.iter().zip(&adt.variants).enumerate() {
        let name = p.interner.get(v.name);
        use check::collect::VariantShape;
        let (written, shape, constructor) = match &v.fields {
            ast::VariantFields::Struct(fs) => (fs.as_slice(), VariantShape::Named, None),
            ast::VariantFields::Tuple(fs) => (fs.as_slice(), VariantShape::Tuple, Some(StructCtor::Tuple)),
            ast::VariantFields::Unit => (&[][..], VariantShape::Unit, Some(StructCtor::Unit)),
        };
        if v.discriminant.is_some() || checked.non_exhaustive || !nominal(name)
            || v.span.file != file || v.span.ctxt != diag::CtxtId::ROOT {
            return Err(unsupported);
        }
        if checked.name != v.name || checked.shape != shape
            || checked.fields.len() != written.len() || checked.disc != slot as i128 { return Err(mismatch()); }
        let docs = v.attrs.iter().map(|attr| doc_comment(p, map, file, attr)).collect::<Result<_, _>>()?;
        let mut fields = Vec::with_capacity(written.len());
        let mut span = v.span;
        for (index, (field, actual)) in written.iter().zip(&checked.fields).enumerate() {
            let key = p.interner.get(actual.name);
            if shape == VariantShape::Tuple {
                if key != index.to_string() { return Err(mismatch()); }
            } else {
                if actual.name != field.name { return Err(mismatch()); }
                if !snake_case(key) { return Err(unsupported); }
            }
            if field.vis != ast::Vis::Private || field.span.ctxt != diag::CtxtId::ROOT
                || actual.span.ctxt != diag::CtxtId::ROOT { return Err(unsupported); }
            if actual.span != p.ast.ty_span(field.ty) || field.span.file != file || actual.span.file != file {
                return Err(mismatch());
            }
            let docs = field.attrs.iter().map(|attr| doc_comment(p, map, file, attr)).collect::<Result<_, _>>()?;
            let ty = record_field(p, actual.ty, slots, parameters.len(), &mut used, 0)?;
            span.hi = actual.span.hi;
            fields.push(RecordField {
                definition: NamedDefinition { name: key.into(), name_span: field.span,
                    span: diag::Span { hi: actual.span.hi, ..field.span } },
                docs, public: true, ty,
            });
        }
        variants.push(EnumVariant {
            definition: NamedDefinition { name: name.into(), span, name_span: v.span }, docs, constructor, fields,
        });
    }
    if used.len() != parameters.len() { return Err(unsupported); }
    Ok(Record {
        id: def, definition: NamedDefinition { name: name.into(), name_span: token, span: item.span }, docs,
        layout: RecordLayout::Rust, must_use, constructor: None, variants: Some(variants), fields: Vec::new(), parameters,
    })
}

fn type_parameters(p: &check::collect::Program, written: &ast::Generics, collected: &ty::Generics)
    -> Result<Vec<NamedDefinition>, Error>
{
    type_parameter_slice(p, written, &collected.params)
}

fn type_parameter_slice(p: &check::collect::Program, written: &ast::Generics, collected: &[ty::ParamDef])
    -> Result<Vec<NamedDefinition>, Error>
{
    let unsupported = Error::Unintegrated("unrepresented generic type parameters");
    let mismatch = || Error::Failed("generic type parameter count differs from checked declaration");
    let mut parameters = Vec::new();
    if collected.len() != written.params.len() { return Err(mismatch()); }
    for (param, checked) in written.params.iter().zip(collected) {
        let ast::GenericParam::Type { name, span, bounds, default: None, attrs } = param else {
            return Err(unsupported);
        };
        let ident = p.interner.get(*name);
        if !bounds.is_empty() || !attrs.is_empty() || checked.name != *name || !matches!(checked.kind, ty::ParamKind::Type)
            || !ident.starts_with(|c: char| c.is_ascii_uppercase()) || !ident.bytes().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(unsupported);
        }
        parameters.push(NamedDefinition { name: ident.into(), name_span: *span, span: *span });
    }
    Ok(parameters)
}

fn nominal_attributes(
    p: &check::collect::Program, map: &diag::SourceMap, item: &ast::Item, file: diag::FileId,
) -> Result<(Vec<DocComment>, Option<diag::Span>), Error> {
    let mut docs = Vec::new();
    let mut must_use = None;
    for attr in &item.attrs {
        if matches!(&item.kind, ast::ItemKind::Struct(_))
            && single_word_attribute(p, attr, diag::CtxtId::ROOT, "repr", "C") {
            // parse_repr already checked the layout. Serialize it in
            // repr_options and inline AdtDefData, not as a doc comment.
            continue;
        }
        if let [name] = attr.path.as_slice()
            && p.interner.get(name.name) == "must_use"
            && matches!(attr.input, ast::AttrInput::None)
            && matches!(attr.style, ast::AttrStyle::Outer)
            && attr.span.ctxt == diag::CtxtId::ROOT && attr.span.file == file
        {
            // The parser's attribute span ends at the name token. Preserve
            // its origin even when whitespace precedes the closing bracket.
            if must_use.replace(attr.span).is_some() {
                return Err(Error::Unintegrated("duplicate must_use attribute"));
            }
        } else {
            docs.push(doc_comment(p, map, file, attr)?);
        }
    }
    Ok((docs, must_use))
}

fn complete_record(
    p: &check::collect::Program, map: &diag::SourceMap, item: &ast::Item, record: &ast::StructDef,
    slots: &BTreeMap<def::DefId, u32>,
) -> Result<Record, Error> {
    use crate::resolve::imports::VisKind;
    let unsupported = Error::Unintegrated("unrepresented record declaration or field");
    let mismatch = || Error::Failed("native struct identity or fields differ from the checked declaration");
    use check::collect::VariantShape;
    let (written, shape, constructor) = match &record.fields {
        ast::VariantFields::Struct(fs) => (fs.as_slice(), VariantShape::Named, None),
        ast::VariantFields::Tuple(fs) => (fs.as_slice(), VariantShape::Tuple, Some(StructCtor::Tuple)),
        ast::VariantFields::Unit => (&[][..], VariantShape::Unit, Some(StructCtor::Unit)),
    };
    let token = record.name_span;
    let Some(name) = map.text(token.file).and_then(|s| s.get(token.lo as usize..token.hi as usize))
        else { return Err(unsupported); };
    if token.file != item.span.file || token.ctxt != diag::CtxtId::ROOT { return Err(unsupported); }
    let (docs, must_use) = nominal_attributes(p, map, item, token.file)?;
    if item.vis != ast::Vis::Public || record.generics.params.len() > 16
        || !record.where_clause.preds.is_empty() || !record.derives.is_empty()
        || !name.starts_with(|c: char| c.is_ascii_uppercase()) || !name.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(unsupported);
    }
    let &id = p.type_names.get(&record.name).ok_or_else(mismatch)?;
    let def = p.def_of_adt(id);
    let adt = p.adt(id);
    let [variant] = adt.variants.as_slice() else { return Err(mismatch()); };
    if def.krate != p.krate || p.adt_by_def(def) != Some(id) || adt.is_enum || adt.name != record.name
        || variant.name != record.name || variant.shape != shape
        || variant.fields.len() != written.len()
    {
        return Err(mismatch());
    }
    let layout = match adt.repr.kind {
        ty::layout::ReprKind::Default if !record.is_union => RecordLayout::Rust,
        ty::layout::ReprKind::C if !record.is_union => RecordLayout::C,
        ty::layout::ReprKind::CUnion if record.is_union => RecordLayout::CUnion,
        _ => return Err(unsupported),
    };
    if adt.non_exhaustive || variant.non_exhaustive || adt.repr != (ty::layout::Repr { kind: adt.repr.kind, ..Default::default() })
        || p.drop_adts.contains(&id)
    {
        return Err(unsupported);
    }
    let tables = p.resolved.as_ref().ok_or_else(mismatch)?;
    let info = tables.def_info.get(&def).ok_or_else(mismatch)?;
    let named = tables.field_vis.get(&def);
    let tuple = tables.tuple_field_vis.get(&def);
    let valid_fields = match (shape, named, tuple) {
        (VariantShape::Named, Some((owner, fields)), None) => *owner == info.module && fields.len() == written.len(),
        (VariantShape::Tuple, None, Some((owner, fields))) => *owner == info.module && fields.len() == written.len(),
        (VariantShape::Unit, None, None) => true,
        _ => false,
    };
    if (info.module == ty::defs::ROOT_MODULE) != (token.file.0 == 0)
        || token.file.0 == 0 && name != p.interner.get(tables.display_names.get(&info.flat).copied().unwrap_or(info.flat))
    { return Err(unsupported); }
    if !matches!(info.vis, VisKind::Pub) || info.flat != record.name || !valid_fields
    {
        return Err(mismatch());
    }
    let parameters = type_parameters(p, &record.generics, &p.gx.adt_generics[id.0 as usize])?;
    let mut used = BTreeSet::new();
    let mut fields = Vec::with_capacity(written.len());
    for (index, (field, checked)) in written.iter().zip(&variant.fields).enumerate() {
        let field_name = p.interner.get(checked.name);
        let access = if let Some((_, fields)) = tuple {
            // Tuple fields do not have a written name. Collection owns their index.
            if field_name != index.to_string() { return Err(mismatch()); }
            fields.get(index)
        } else {
            if checked.name != field.name { return Err(mismatch()); }
            if !snake_case(field_name) { return Err(unsupported); }
            named.and_then(|(_, fields)| fields.get(&field.name))
        };
        if !matches!(field.vis, ast::Vis::Public | ast::Vis::Private) {
            return Err(unsupported);
        }
        let public = field.vis == ast::Vis::Public;
        let docs = field.attrs.iter().map(|attr| doc_comment(p, map, token.file, attr)).collect::<Result<_, _>>()?;
        if !matches!((public, access), (true, Some(VisKind::Pub)) | (false, Some(VisKind::Priv)))
            || checked.span != p.ast.ty_span(field.ty) || field.span.file != checked.span.file
            || field.span.ctxt != diag::CtxtId::ROOT || checked.span.ctxt != diag::CtxtId::ROOT
        {
            return Err(mismatch());
        }
        let field_type = record_field(p, checked.ty, slots, parameters.len(), &mut used, 0)?;
        let span = diag::Span { hi: checked.span.hi, ..field.span };
        fields.push(RecordField {
            definition: NamedDefinition { name: field_name.into(), name_span: field.span, span },
            docs, public, ty: field_type,
        });
    }
    let definition = NamedDefinition { name: name.into(), name_span: record.name_span, span: item.span };
    if used.len() != parameters.len() { return Err(unsupported); }
    Ok(Record { layout, id: def, definition, docs, must_use, parameters, fields, variants: None, constructor })
}

fn record_field(
    p: &check::collect::Program, t: ty::Ty, slots: &BTreeMap<def::DefId, u32>,
    parameters: usize, used: &mut BTreeSet<u32>, depth: usize,
) -> Result<FieldType, Error> {
    if depth > 64 { return Err(Error::Unintegrated("record field nesting limit")); }
    match p.tys.kind(t) {
        ty::TyKind::Param(slot) if (slot.0 as usize) < parameters => {
            used.insert(slot.0);
            Ok(FieldType::Parameter(slot.0))
        }
        ty::TyKind::Array(element, length) => {
            let ty::ConstKind::Int(n) = p.tys.const_kind(length) else {
                return Err(Error::Unintegrated("array field requires a resolved length"));
            };
            let n = u64::try_from(n).map_err(|_| Error::Unintegrated("array length exceeds target usize"))?;
            let element = record_field(p, element, slots, parameters, used, depth + 1)?;
            Ok(FieldType::Array(Box::new(element), n))
        }
        ty::TyKind::Unit => Ok(FieldType::Tuple(Vec::new())),
        ty::TyKind::Tuple(items) => {
            let elements = p.tys.tys_of(items).iter().map(|&element|
                record_field(p, element, slots, parameters, used, depth + 1)
            ).collect::<Result<_, _>>()?;
            Ok(FieldType::Tuple(elements))
        }
        ty::TyKind::Adt(def, args) => {
            let &owner = slots.get(&def).ok_or(Error::Unintegrated("field type outside the public record inventory"))?;
            let arguments = p.tys.args(args).iter().map(|arg| {
                let t = arg.as_ty().ok_or(Error::Unintegrated("non-type record argument"))?;
                record_field(p, t, slots, parameters, used, depth + 1)
            }).collect::<Result<_, _>>()?;
            Ok(FieldType::Record(owner, arguments))
        }
        kind => scalar_type(kind).map(FieldType::Scalar),
    }
}

fn complete_family(p: &check::collect::Program, map: &diag::SourceMap, source: &str) -> Result<Family, Error> {
    let unsupported = Error::Unintegrated("projection provider does not have the represented checked declaration inventory");
    let fail = Error::Failed("native projection provider identities do not join checked declarations");
    let items: Vec<_> = p.ast.items.iter().filter(|item| !matches!(item.kind, ast::ItemKind::Fn(_))).collect();
    if !p.imported_crates.is_empty() || !p.ast.stmt_items.is_empty()
        || map.file_count() != 1 || !source.strip_prefix('\u{feff}').unwrap_or(source).is_ascii()
        || has_bare_carriage_return(source)
        || items.len() < 2 || items.len() > 3 || items.iter().any(|item| !item.attrs.is_empty())
        || standard_library(p)?
    {
        return Err(unsupported);
    }
    let [receiver, family, tail @ ..] = items.as_slice() else { return Err(unsupported); };
    let (ast::ItemKind::Struct(receiver_ast), ast::ItemKind::Trait(trait_ast)) = (&receiver.kind, &family.kind) else {
        return Err(unsupported);
    };
    if receiver.vis != ast::Vis::Public || family.vis != ast::Vis::Public
        || !matches!(receiver_ast.fields, ast::VariantFields::Unit)
        || !receiver_ast.generics.params.is_empty() || !receiver_ast.where_clause.preds.is_empty()
        || !receiver_ast.derives.is_empty() || !trait_ast.inner_attrs.is_empty()
        || trait_ast.is_unsafe || trait_ast.is_auto || !trait_ast.generics.params.is_empty()
        || !trait_ast.where_clause.preds.is_empty() || !trait_ast.bounds.is_empty()
        || !trait_ast.fns.is_empty() || !trait_ast.consts.is_empty()
    {
        return Err(unsupported);
    }
    let [item] = trait_ast.types.as_slice() else { return Err(unsupported); };
    if !item.attrs.is_empty() || item.default.is_some() { return Err(unsupported); }
    let named = |name, name_span, span| NamedDefinition { name: p.interner.get(name).into(), name_span, span };
    let lifetime = |generics: &ast::Generics| match generics.params.as_slice() {
        [ast::GenericParam::Lifetime { lt, bounds, .. }] if bounds.is_empty() => Some(NamedDefinition {
            name: format!("'{}", p.interner.get(lt.name)), span: lt.span, name_span: lt.span,
        }),
        _ => None,
    };
    let Some(trait_lifetime) = lifetime(&item.generics) else { return Err(unsupported); };
    let Some(&trait_id) = p.gx.trait_names.get(&trait_ast.name) else { return Err(fail); };
    let Some(trait_record) = p.gx.index.trait_record(trait_id) else { return Err(fail); };
    let Some(associated) = trait_record.assoc_by_name(item.name) else { return Err(fail); };
    let Some(declared) = p.gx.trait_assoc_generics.get(&associated) else { return Err(fail); };
    if declared.reference_family_lifetime(&p.tys, p.gx.lang.sized).is_none() { return Err(fail); }
    let implementation = match tail {
        [] if p.gx.index.impls_of_trait(trait_id).is_empty() => None,
        [source_impl] => {
            let ast::ItemKind::Impl(implementation) = &source_impl.kind else { return Err(unsupported); };
            let [value] = implementation.types.as_slice() else { return Err(unsupported); };
            if implementation.is_unsafe || implementation.is_negative || implementation.in_body
                || !implementation.generics.params.is_empty() || !implementation.where_clause.preds.is_empty()
                || !implementation.inner_attrs.is_empty() || !implementation.fns.is_empty() || !implementation.consts.is_empty()
                || !value.attrs.is_empty()
            {
                return Err(unsupported);
            }
            let Some(impl_lifetime) = lifetime(&value.generics) else { return Err(unsupported); };
            let [id] = p.gx.index.impls_of_trait(trait_id) else { return Err(fail); };
            let record = p.gx.index.peek(*id);
            let Some(assignment) = p.gx.impl_assoc_generics.get(&(record.def, associated)) else { return Err(fail); };
            let Some(region) = assignment.declaration.single_lifetime() else { return Err(fail); };
            let ty::TyKind::Ref(actual, ty::Mut::Shared, inner) = p.tys.kind(assignment.value) else { return Err(fail); };
            if actual != region { return Err(fail); }
            // The metadata clause must name this checked receiver and the
            // assignment's own binder, never the trait's parent parameter.
            let receiver_outlives = match (value.where_clause.preds.as_slice(), assignment.declaration.region_predicates.as_slice()) {
                ([], []) => None,
                ([ast::WherePred::Type { binder, bounds, .. }], [ty::Predicate::TypeOutlives(receiver, bound)])
                    if binder.is_empty() && *bound == region
                        && matches!(p.tys.args(record.trait_ref.args), [ty::GenericArg::Ty(actual)] if actual == receiver) =>
                {
                    let [ast::TraitBound::Lifetime(lt)] = bounds.as_slice() else { return Err(unsupported); };
                    Some(lt.span)
                }
                _ => return Err(unsupported),
            };
            Some(FamilyImplementation {
                receiver_outlives,
                span: implementation.span, item: named(value.name, value.name_span, value.span),
                lifetime: impl_lifetime, referent: ProjectionReferent::from_type(&p.tys, inner).ok_or(fail)?,
            })
        }
        _ => return Err(unsupported),
    };
    Ok(Family {
        receiver: named(receiver_ast.name, receiver_ast.name_span, receiver.span),
        family: named(trait_ast.name, trait_ast.name_span, family.span),
        item: named(item.name, item.name_span, item.span),
        lifetime: trait_lifetime,
        implementation,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Visibility {
    Public,
    Private,
}

#[derive(Clone)]
pub(crate) struct Parameter {
    name: String,
    span: diag::Span,
    ty: InputType<ScalarType>,
}

impl Parameter {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn span(&self) -> diag::Span {
        self.span
    }
    pub(crate) fn ty(&self) -> &InputType<ScalarType> {
        &self.ty
    }
}

/// Every field comes from one actual collected/checked native declaration.
/// A retained source doc comment attached to a completed declaration.
#[derive(Clone)]
pub(crate) struct DocComment {
    pub(crate) span: diag::Span,
    pub(crate) text: String,
    pub(crate) block: bool,
}

/// Original Rust definition indices are deliberately absent: the metadata
/// context must create those identities and retain an explicit mapping.
#[derive(Clone)]
pub(crate) struct Function {
    pub(crate) extern_c: bool,
    pub(crate) no_mangle: bool,
    pub(crate) module: Option<u32>,
    pub(crate) receiver: Option<(String, diag::Span)>,
    definition: def::DiskDefId,
    local: def::LocalDefId,
    name: String,
    name_span: diag::Span,
    span: diag::Span,
    visibility: Visibility,
    docs: Vec<DocComment>,
    inline_never: bool,
    /// Zero-based formal returned by a checked const body, value and return type spans.
    pub(crate) const_body: Option<(ty::defs::ScalarBody, diag::Span, diag::Span)>,
    parameters: Vec<Parameter>,
    result: ScalarType,
    pub(crate) overflow: BTreeSet<&'static str>,
    calls: BTreeSet<def::DiskDefId>,
}

impl Function {
    pub(crate) fn definition(&self) -> def::DiskDefId {
        self.definition
    }
    pub(crate) fn local(&self) -> def::LocalDefId {
        self.local
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn name_span(&self) -> diag::Span {
        self.name_span
    }
    pub(crate) fn span(&self) -> diag::Span {
        self.span
    }
    pub(crate) fn visibility(&self) -> Visibility {
        self.visibility
    }
    pub(crate) fn docs(&self) -> &[DocComment] {
        &self.docs
    }
    pub(crate) fn inline_never(&self) -> bool {
        self.inline_never
    }
    pub(crate) fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }
    pub(crate) fn result(&self) -> ScalarType {
        self.result
    }
    pub(crate) fn calls(&self) -> &BTreeSet<def::DiskDefId> {
        &self.calls
    }
}

/// One complete body accepted by the native checker, lowerer and borrow checker.
/// These records are created only while consuming that body's actual IR. They
/// are an inventory of native work, not a claim that Rust metadata obligations
/// (including declaration lints) have been completed.
#[derive(Clone)]
pub(crate) struct AcceptedBody {
    pub(crate) local: def::LocalDefId,
    pub(crate) definition: def::DiskDefId,
    pub(crate) body: ast::BlockId,
    pub(crate) expr_base: u32,
    pub(crate) expressions: std::sync::Arc<Vec<ExpressionResolution>>,
    pub(crate) pat_base: u32,
    pub(crate) bindings: std::sync::Arc<[Option<u32>]>,
    // A request for arithmetic analysis, never an authorization to emit.
    pub(crate) needs_totality: bool,
    pub(crate) lowered_callbacks: Vec<usize>,
    pub(crate) lowered_calls: Option<BTreeSet<def::DiskDefId>>,
    pub(crate) generated_uses: Option<BTreeSet<def::DiskDefId>>,
}

/// Arena-independent facts observed in the native body's actual checked table.
/// `Other` does not grant a metadata completion proof for the expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpressionResolution {
    None,
    Parameter(usize),
    Local(u32),
    Function(def::DiskDefId),
    ImportedFunction(def::DiskDefId),
    LinearCall(def::DiskDefId),
    ReferenceLoad,
    FirstField,
    PrimitiveOperands,
    IntegerMethod(usize),
    CeilingHalf,
    LiteralInteger(ty::IntTy),
    Constant(ScalarType, u64),
    LayoutValue(u64),
    SliceQuery,
    Indirect,
    Other,
}

impl AcceptedBody {
    pub(crate) fn local(&self) -> def::LocalDefId { self.local }
    pub(crate) fn definition(&self) -> def::DiskDefId { self.definition }
    pub(crate) fn body(&self) -> ast::BlockId { self.body }
    pub(crate) fn expression(&self, id: ast::ExprId) -> Option<ExpressionResolution> {
        self.expressions.get(id.0.checked_sub(self.expr_base)? as usize).copied()
    }
    fn binding(&self, id: ast::PatId) -> Option<u32> {
        self.bindings.get(id.0.checked_sub(self.pat_base)? as usize).copied().flatten()
    }
    pub(crate) fn lowered_calls(&self) -> Option<&BTreeSet<def::DiskDefId>> { self.lowered_calls.as_ref() }
    /// Actual source-function slots printed by the generator, including this
    /// function's own definition. Backend helper symbols are recorded on the
    /// emitted object separately.
    pub(crate) fn generated_uses(&self) -> Option<&BTreeSet<def::DiskDefId>> { self.generated_uses.as_ref() }
}

pub(crate) struct View<'a> {
    pub program: &'a check::collect::Program,
    pub source: &'a str,
    pub map: &'a diag::SourceMap,
    pub bodies: &'a [AcceptedBody],
    pub identifier: &'a dyn Fn(crate::intern::Sym, diag::Span) -> Option<diag::Span>,
}
impl View<'_> {
    fn program(&self) -> &check::collect::Program { self.program }
    fn source(&self) -> &str { self.source }
    fn source_map(&self) -> &diag::SourceMap { self.map }
    fn accepted_bodies(&self) -> &[AcceptedBody] { self.bodies }
    fn identifier_span(&self, name: crate::intern::Sym, span: diag::Span) -> Option<diag::Span> { (self.identifier)(name, span) }
}

pub(crate) fn complete(prepared: View<'_>, inventory: Option<&Inventory>, types: Option<&Types>) -> Result<Vec<Function>, Error> {
    let generated = inventory.is_none();
    let p = prepared.program();
    let syntax = &p.ast;
    if has_bare_carriage_return(prepared.source()) {
        return Err(Error::Unintegrated("bare carriage return in source"));
    }
    let modules = types.and_then(Types::modules).filter(|m| !m.declarations.is_empty());
    if prepared.source_map().file_count() != 1 && modules.is_none() {
        return Err(Error::Unintegrated("multiple source-file metadata generations"));
    }
    if !syntax.stmt_items.is_empty()
        || !syntax.anon_consts.is_empty()
        || !syntax.paren_tys.is_empty()
        || p.consts.len() != p.const_defs.len()
        || p.const_defs.iter().filter(|id| id.krate == p.krate).count() != match types { Some(Types::Items { constants, .. }) => constants.len(), _ => 0 }
        || !p.statics.is_empty()
        || !p.body_consts.is_empty()
        || !p.body_items.is_empty()
        || !p.body_type_items.is_empty()
        || !p.std_fns.is_empty()
        || generated && !p.shipped_ranges.is_empty()
        || generated && !p.imported_crates.is_empty()
    {
        return Err(Error::Unintegrated("non-function definitions, nested syntax or additional lint obligations"));
    }
    if generated && standard_library(p)? {
        return Err(Error::Failed("native root policy differs from its admitted source"));
    }
    let type_items = types.map_or(0, Types::item_count);
    // A retained library has already joined every slot (including stubs
    // and shipped methods) to the scan. The generated object interface has
    // no shipped items, imports or synthetic bodies and covers every slot.
    let bodies = prepared.accepted_bodies().len();
    let (declarations, functions) = match inventory {
        Some(facts) => (facts.provider_declarations, facts.provider_scanned),
        None => (syntax.items.iter().map(declaration_width).sum(), p.fns.len()),
    };
    let templates = match types { Some(Types::Items { templates, .. }) => templates.len(), _ => 0 };
    if declarations != bodies + type_items || functions != bodies + templates {
        return Err(Error::Unintegrated("the checked functions and type declarations do not cover the complete declaration set"));
    }
    let mut functions = Vec::new();
    let mut identities = BTreeSet::new();
    let mut covered_items = BTreeSet::new();
    for body in prepared.accepted_bodies() {
        let id = body.local();
        let Some(info) = p.fns.get(id.0 as usize) else {
            return Err(Error::Failed("accepted body has no collected declaration"));
        };
        if p.disk_id(id) != body.definition() || !identities.insert(body.definition()) {
            return Err(Error::Failed("accepted body identity is missing or duplicated"));
        }
        use check::collect::FnLoc;
        let (item_index, method) = match info.loc {
            FnLoc::Item(i) => (i, None),
            FnLoc::Impl(i, k) => (i, Some(k)),
            _ => return Err(Error::Unintegrated("associated or nested definition metadata")),
        };
        let item = syntax.items.get(item_index as usize).ok_or(Error::Failed("native function item is absent"))?;
        let function = info.def(syntax);
        let mut parameters = Vec::new();
        let mut receiver = None;
        let mut trait_method = None;
        let mut span = item.span;
        if let (ast::ItemKind::Impl(imp), Some(k)) = (&item.kind, method) {
            let unsupported = || Error::Unintegrated("method receiver or trait signature lacks a completed representation");
            let (Some(this), Some(Types::Items { records, traits, .. })) =
                (&function.self_param, types) else { return Err(unsupported()); };
            let (name, scalar, subject) = if imp.trait_ref.is_some() {
                let (tr, subject) = traits.iter().find_map(|tr| tr.implementations.iter()
                    .find(|(_, at)| *at == item.span).map(|&(subject, _)| (tr, subject))).ok_or_else(unsupported)?;
                let method = tr.methods.iter().find(|m| m.definition.name == p.interner.get(function.name))
                    .ok_or(Error::Failed("trait method has no checked declaration"))?;
                if function.vis != ast::Vis::Private {
                    return Err(unsupported());
                }
                trait_method = Some(method);
                match subject {
                    TraitSubject::Scalar(kind) => (kind.name().to_owned(), kind, kind.kind()),
                    TraitSubject::Record(slot) => {
                        let record = records.get(slot as usize).ok_or_else(unsupported)?;
                        let [RecordField { ty: FieldType::Scalar(kind), .. }] = record.fields.as_slice() else { return Err(unsupported()); };
                        (record.definition.name.clone(), *kind, ty::TyKind::Adt(record.id, ty::EMPTY_ARGS))
                    }
                }
            } else {
                let Some(owner) = info.owner else { return Err(unsupported()); };
                let record = records.iter().find(|r| r.id == p.def_of_adt(owner) && r.definition.span.file == item.span.file)
                    .ok_or(Error::Unintegrated("method receiver was not completed"))?;
                let [RecordField { ty: FieldType::Scalar(kind), .. }] = record.fields.as_slice() else { return Err(unsupported()); };
                if function.vis != ast::Vis::Public
                    || !p.methods.get(&(owner, function.name)).is_some_and(|list| list.as_slice() == [id]) {
                    return Err(unsupported());
                }
                (record.definition.name.clone(), *kind, ty::TyKind::Adt(record.id, ty::EMPTY_ARGS))
            };
            if !item.attrs.is_empty() || !imp.inner_attrs.is_empty() || imp.is_unsafe || imp.is_negative
                || imp.in_body || !imp.generics.params.is_empty()
                || !imp.where_clause.preds.is_empty() || !imp.consts.is_empty() || !imp.types.is_empty()
                || !function.attrs.is_empty()
                || this.mutable || this.lifetime.is_some() || this.ty.is_some() || !this.attrs.is_empty()
                || imp.fns.get(k as usize).is_none_or(|f| f.name != function.name)
            {
                return Err(unsupported());
            }
            receiver = Some((name, item.span));
            // The receiver's checked type owns both the nominal identity
            // and the adjustment. A scalar ABI alone cannot describe a loan.
            let Some(&checked) = info.params.first() else { return Err(unsupported()); };
            let (base, ty) = match (this.kind, p.tys.kind(checked)) {
                (ast::SelfKind::Value, _) => (checked, InputType::Value(scalar)),
                (kind @ (ast::SelfKind::Ref | ast::SelfKind::RefMut), ty::TyKind::Ref(_, m, inner))
                    if m.is_mut() == (kind == ast::SelfKind::RefMut) =>
                    (inner, InputType::Borrow { referent: scalar, mutable: m.is_mut() }),
                _ => return Err(unsupported()),
            };
            if p.tys.kind(base) != subject || trait_method.is_some_and(|m| m.input != ty.map(|_| ()))
                || this.span.hi.saturating_sub(this.span.lo) < 4 {
                return Err(Error::Failed("method receiver identity changed"));
            }
            let ident = diag::Span { lo: this.span.hi - 4, ..this.span };
            parameters.push(Parameter { name: "self".into(), span: ident, ty });
            span = diag::Span { hi: syntax.block(body.body()).span.hi, ..function.name_span };
        } else if !matches!(item.kind, ast::ItemKind::Fn(_)) || method.is_some()
            || function.vis != item.vis || item.attrs.len() != function.attrs.len()
            || item.attrs.iter().zip(&function.attrs).any(|(item, function)| item.span != function.span)
            || function.self_param.is_some()
        {
            return Err(Error::Failed("native function identity differs from its declaration"));
        }
        if !covered_items.insert((item_index, method)) || function.body != Some(body.body()) || function.name != info.name {
            return Err(Error::Failed("native body/declaration joining is not one-to-one"));
        }
        let extern_c = function.qual.abi.is_some();
        if function.is_test
            || function.qual != (ast::FnQual { is_const: info.is_const, abi: function.qual.abi, ..Default::default() })
            || extern_c && (method.is_some() || info.is_const || function.qual.abi.is_some_and(|at|
                at != u32::MAX && syntax.strings.get(at as usize).is_none_or(|s| s != "C")))
            || function.variadic
            || !function.generics.params.is_empty()
            || !function.where_clause.preds.is_empty()
            || p.gx.fn_class.get(id.0 as usize) != Some(&check::generics::FnClass::Plain)
        {
            return Err(Error::Unintegrated("function attributes, qualifiers, generics or predicates"));
        }
        let visibility = match function.vis {
            ast::Vis::Private if trait_method.is_some() => Visibility::Public,
            ast::Vis::Public => Visibility::Public,
            ast::Vis::Private => Visibility::Private,
            ast::Vis::Restricted { .. } => return Err(Error::Unintegrated("restricted visibility metadata")),
        };
        let mut docs = Vec::new();
        let mut inline_never = false;
        let mut no_mangle = false;
        for attr in &function.attrs {
            if attr.path.len() == 1 && p.interner.get(attr.path[0].name) == "no_mangle" {
                if no_mangle || method.is_some() || visibility != Visibility::Public || info.is_const
                    || attr.style != ast::AttrStyle::Outer || !matches!(attr.input, ast::AttrInput::None)
                    || attr.span.ctxt != diag::CtxtId::ROOT || attr.span.file != diag::FileId(0) {
                    return Err(Error::Unintegrated("unmangled export requires one public root function"));
                }
                no_mangle = true;
            } else if single_word_attribute(p, attr, diag::CtxtId::ROOT, "inline", "never") {
                if inline_never {
                    return Err(Error::Unintegrated("duplicate inlining attribute lint diagnostics"));
                }
                inline_never = true;
            } else {
                docs.push(doc_comment(p, prepared.source_map(), function.name_span.file, attr)?);
            }
        }
        if info.params.len() != function.params.len() + parameters.len()
            || function.params.len() > 64
            || function.ret.is_none()
        {
            return Err(Error::Unintegrated("unrepresented parameter inventory or inferred return declaration"));
        }
        let result = scalar_type(p.tys.kind(info.ret))?;
        let member = modules.and_then(|m| m.members.get(&p.def_id(id)));
        // Methods live under the checked receiver's impl, never in
        // the free-function scope. The receiver and impl were joined
        // above by DefId and file, including through root reexports.
        let module = if receiver.is_some() { span.file.0.checked_sub(1) } else { member.map(|m| m.0) };
        if module.is_some() != (span.file != diag::FileId(0)) || span.file != function.name_span.file {
            return Err(Error::Failed("native function has no matching source module"));
        }
        let name = match member {
            Some((_, name)) => name.as_str(),
            None if receiver.is_none() => source_name(p, function.name),
            None => p.interner.get(function.name),
        };
        if !snake_case(name) {
            return Err(Error::Unintegrated("function naming lint diagnostics"));
        }
        for (parameter, &checked_type) in function.params.iter().zip(&info.params[parameters.len()..]) {
            if parameter.mutable || parameter.pat.is_some() || !parameter.attrs.is_empty() {
                return Err(Error::Unintegrated("parameter pattern, attribute or mutation lint obligations"));
            }
            let name = p.interner.get(parameter.name);
            if !snake_case(name) {
                return Err(Error::Unintegrated("parameter naming lint diagnostics"));
            }
            let span = prepared
                .identifier_span(parameter.name, parameter.span)
                .ok_or(Error::Failed("parameter name is not bound to its original token"))?;
            let ty = match p.tys.kind(checked_type) {
                ty::TyKind::Ref(_, m, inner) if !generated && !info.is_const
                    && matches!(syntax.ty(parameter.ty), ast::TyExpr::Ref { lifetime: None, mutable, .. } if *mutable == m.is_mut()) =>
                    InputType::Borrow { referent: scalar_type(p.tys.kind(inner))?, mutable: m.is_mut() },
                ty::TyKind::FnPtr(id) if !info.is_const && method.is_none() => {
                    let binder = p.tys.sig(id);
                    let sig = binder.value;
                    let inputs = p.tys.tys_of(sig.inputs);
                    let direct = |ty| match p.tys.kind(ty) {
                        ty::TyKind::Int(k) if has_direct_integer_abi(k) => Ok(ScalarType::Integer(k)),
                        _ => Err(Error::Unintegrated("function pointer requires a direct integer signature")),
                    };
                    if binder.count != 0 || sig.is_unsafe || sig.free_slots != 0 || inputs.len() > 64 {
                        return Err(Error::Unintegrated("function pointer binder or safety"));
                    }
                    InputType::Function { extern_c: sig.extern_c,
                        inputs: inputs.iter().copied().map(direct).collect::<Result<_,_>>()?, output: direct(sig.output)? }
                }
                kind => InputType::Value(scalar_type(kind)?),
            };
            parameters.push(Parameter { name: name.into(), span, ty });
        }
        let mut reads = BodyReads::default();
        value_block(p, body, body.body(), 0, &mut reads)?;
        if reads.expressions.iter().copied().ne(function.exprs.0..function.exprs.1) {
            return Err(Error::Unintegrated("unrepresented native expressions in the accepted body"));
        }
        if parameters.iter().enumerate().any(|(index, parameter)| !reads.parameters.contains(&index) && !parameter.name.starts_with('_')) {
            return Err(Error::Unintegrated("unused parameter lint diagnostics"));
        }
        if reads.parameters.iter().any(|&index| index >= parameters.len()) {
            return Err(Error::Failed("native parameter resolution names another binding"));
        }
        if reads.locals.values().any(|&used_or_ignored| !used_or_ignored) {
            return Err(Error::Unintegrated("unused local lint diagnostics"));
        }
        let const_body = if info.is_const {
            let unsupported = Error::Unintegrated("constant body requires unrepresented CTFE MIR");
            let block = syntax.block(body.body());
            let value = block.tail.ok_or(unsupported)?;
            if receiver.is_some() || !block.stmts.is_empty() || !block.tail_attrs.is_empty() {
                return Err(Error::Unintegrated("constant body requires additional CTFE operations"));
            }
            let mut ops = Vec::new();
            let (slot, ty) = scalar_const(syntax, body, &parameters, value, &mut ops,
                p.overflow_checks && p.totality.get().is_none(), &mut Vec::new())?;
            if ty != result { return Err(Error::Failed("constant expression result type changed")); }
            let program = if ops.is_empty() {
                ty::defs::ScalarBody::Argument(slot)
            } else {
                ty::defs::ScalarBody::Expression(ops.into())
            };
            Some((program, syntax.expr_span(value), syntax.ty_span(function.ret.unwrap())))
        } else {
            None
        };
        if trait_method.is_some_and(|method| result != method.result || parameters.len() != 1) {
            return Err(Error::Failed("checked method signature differs from its trait"));
        }
        for transfer in reads.transfers {
            let Some(Types::Items { templates, .. }) = types else {
                return Err(Error::Failed("linear call has no template inventory"));
            };
            if !templates.iter().any(|t| t.id == transfer && t.inputs.len() == 1
                && !t.projected && t.moves == [0] && t.inputs[0].2 == t.output) {
                return Err(Error::Unintegrated("linear call does not match the published template"));
            }
        }
        // Callback occurrences are parameter slots, never static
        // dependencies. Retain multiplicity even for repeated calls.
        reads.callbacks.sort_unstable();
        if body.lowered_callbacks != reads.callbacks {
            return Err(Error::Unintegrated("checked and lowered callback parameters differ"));
        }
        let calls = reads.calls;
        if body.lowered_calls() != Some(&calls) {
            return Err(Error::Unintegrated("checked and lowered body call graphs do not have the same represented edges"));
        }
        let mut generated_uses = calls.clone();
        generated_uses.insert(body.definition());
        if generated && body.generated_uses() != Some(&generated_uses) {
            return Err(Error::Unintegrated("generated source-function graph has unrepresented instance edges"));
        }
        if extern_c && (!matches!(result, ScalarType::Integer(k) if has_direct_integer_abi(k))
            || parameters.iter().any(|p| !matches!(p.ty, InputType::Value(ScalarType::Integer(k)) if has_direct_integer_abi(k)))) {
            return Err(Error::Unintegrated("C calling convention needs direct integer parameters and result"));
        }
        functions.push(Function {
            extern_c, no_mangle,
            module,
            definition: body.definition(),
            local: id,
            name: name.into(),
            name_span: function.name_span,
            span,
            receiver,
            visibility,
            docs,
            inline_never,
            const_body,
            parameters,
            result,
            overflow: reads.overflow,
            calls,
        });
    }
    if generated {
        require_direct_integer_abi(&functions)?;
    }
    functions.sort_by_key(|function| (function.span.file.0, function.span.lo));
    if let Some(modules) = modules {
        let Some(Types::Items { constants, records, reexports, .. }) = types else { unreachable!() };
        let record_exports: BTreeSet<_> = reexports.iter().filter_map(|r| match r.target {
            ExportTarget::Record(slot) => Some(slot), _ => None,
        }).collect();
        for (slot, r) in records.iter().enumerate() {
            if r.definition.span.file.0.checked_sub(1).is_some_and(|i| !modules.declarations[i as usize].2)
                && !record_exports.contains(&slot) {
                return Err(Error::Unintegrated("unexported module record requires reachability and lint metadata"));
            }
        }
        let constant_exports: BTreeSet<_> = reexports.iter().filter_map(|r| match r.target {
            ExportTarget::Constant(slot) => Some(slot), _ => None,
        }).collect();
        for (slot, c) in constants.iter().enumerate() {
            if c.public && c.definition.span.file.0.checked_sub(1).is_some_and(|i| !modules.declarations[i as usize].2)
                && !constant_exports.contains(&slot) {
                return Err(Error::Unintegrated("unexported module constant requires reachability and lint metadata"));
            }
        }
        let exports: BTreeSet<_> = reexports.iter().filter_map(|r| match r.target {
            ExportTarget::Function(id) => Some(id), _ => None,
        }).collect();
        for f in &functions {
            if f.receiver.is_none() && f.module.is_some_and(|slot| !modules.declarations[slot as usize].2)
                && f.visibility == Visibility::Public && !exports.contains(&f.definition) {
                return Err(Error::Unintegrated("unexported module function requires reachability and lint metadata"));
            }
        }
        for i in 1..modules.sources.file_count() {
            if !modules.sources.text(diag::FileId(i as u32)).is_some_and(str::is_ascii) {
                return Err(Error::Unintegrated("Unicode outside root source"));
            }
        }
    }
    let source = prepared.source();
    let content = source.strip_prefix('\u{feff}').unwrap_or(source);
    if !content.is_ascii() {
        // Checked literal payloads and docs introduce no identifier or lint
        // obligations. Functions can occur out of source order after collection.
        let mut payloads = Vec::new();
        for function in functions.iter().filter(|f| f.module.is_none()) {
            payloads.extend(function.docs.iter().map(|doc| doc.span));
            let (lo, hi) = p.fn_def(function.local()).exprs;
            for index in lo..hi {
                let expr = ast::ExprId(index);
                if matches!(p.ast.expr(expr), ast::Expr::ByteStr(_)) {
                    let span = p.ast.expr_span(expr);
                    if span.file == diag::FileId(0) && span.ctxt == diag::CtxtId::ROOT {
                        payloads.push(span);
                    }
                }
            }
        }
        payloads.sort_unstable_by_key(|s| s.lo);
        let mut cursor = source.len() - content.len();
        for span in payloads {
            if source.get(cursor..span.lo as usize).is_none_or(|text| !text.is_ascii()) {
                return Err(Error::Unintegrated("Unicode source outside completed function documentation"));
            }
            cursor = span.hi as usize;
        }
        if source.get(cursor..).is_none_or(|text| !text.is_ascii()) {
            return Err(Error::Unintegrated("Unicode source outside completed function documentation"));
        }
    }
    // The only nominal parameter is a public record receiver. Local call
    // edges within this root module may name private functions.
    let by_identity: BTreeMap<_, _> = functions.iter().enumerate().map(|(index, function)| (function.definition, index)).collect();
    let imported = |id: &def::DiskDefId| p.imported_crates.values().any(|stable| *stable == id.krate);
    let mut incoming = vec![0usize; functions.len()];
    for function in &functions {
        for call in &function.calls {
            if imported(call) { continue; }
            let target = *by_identity.get(call).ok_or(Error::Unintegrated("external call metadata or emitted dependency"))?;
            incoming[target] += 1;
        }
    }
    let mut ready: Vec<_> = incoming.iter().enumerate().filter_map(|(i, &n)| (n == 0).then_some(i)).collect();
    let mut acyclic = 0;
    // A Rust panic cannot unwind out of extern "C". Propagate the
    // boundary through local helpers using the existing caller-first
    // order. Until a terminate pad is available, reject any escaping
    // edge without an unwind guarantee, including imports.
    let mut no_escape: Vec<_> = functions.iter().map(|f| p.unwind && f.extern_c).collect();
    while let Some(index) = ready.pop() {
        acyclic += 1;
        let protected = no_escape[index];
        if protected && (!functions[index].overflow.is_empty()
            || functions[index].parameters.iter().any(|p| matches!(p.ty, InputType::Function { extern_c: false, .. }))) {
            return Err(Error::Unintegrated("C boundary requires panic termination"));
        }
        for call in &functions[index].calls {
            if imported(call) {
                if protected && p.totality.get().is_none() {
                    return Err(Error::Unintegrated("C boundary requires an imported unwind guarantee"));
                }
                continue;
            }
            let target = by_identity[call];
            no_escape[target] |= protected;
            incoming[target] -= 1;
            if incoming[target] == 0 {
                ready.push(target);
            }
        }
    }
    if acyclic != functions.len() {
        return Err(Error::Unintegrated("recursive body liveness and recursion lint obligations"));
    }
    let mut reachable = BTreeSet::new();
    let mut pending: Vec<_> =
        functions.iter().enumerate().filter_map(|(i, function)| (function.visibility == Visibility::Public).then_some(i)).collect();
    while let Some(index) = pending.pop() {
        if reachable.insert(index) {
            pending.extend(functions[index].calls.iter().filter_map(|call| by_identity.get(call).copied()));
        }
    }
    if reachable.len() != functions.len() {
        return Err(Error::Unintegrated("unused private definition lint diagnostics"));
    }
    if functions.is_empty() && types.is_none() {
        return Err(Error::Unintegrated("empty exported graph"));
    }
    Ok(functions)
}

// The expression walk already bounds depth and checks the complete set of
// reads. Eager boolean operations are equivalent to short-circuit evaluation
// here because every admitted leaf is an argument and every operation is total.
fn scalar_const(
    syntax: &ast::Ast, body: &AcceptedBody, params: &[Parameter], id: ast::ExprId,
    ops: &mut Vec<ty::defs::ScalarStep>, checked: bool, path: &mut Vec<(usize, bool)>,
) -> Result<(usize, ScalarType), Error> {
    use ast::BinOp;
    let unsupported = Error::Unintegrated("constant body requires additional CTFE operations");
    if ops.len() >= 128 { return Err(unsupported); }
    // Retain the inferred width, including for unsuffixed constants. Signed
    // literal minima are checked before encoding their two's complement bits.
    let literal = match (syntax.expr(id), body.expression(id)) {
        (ast::Expr::Int(value, _), Some(ExpressionResolution::LiteralInteger(int))) => {
            if *value > int.max128() { return Err(unsupported); }
            Some((ScalarType::Integer(int), *value as u64))
        }
        (ast::Expr::Unary { op: ast::UnOp::Neg, expr }, _) => {
            let (ast::Expr::Int(value, _), Some(ExpressionResolution::LiteralInteger(int))) =
                (syntax.expr(*expr), body.expression(*expr)) else { return Err(unsupported); };
            if !int.signed() || *value > (1u128 << (int.bits() - 1)) { return Err(unsupported); }
            let mask = (1u128 << int.bits()) - 1;
            Some((ScalarType::Integer(int), (value.wrapping_neg() & mask) as u64))
        }
        (ast::Expr::Path(_), Some(ExpressionResolution::Constant(ty, bits))) => Some((ty, bits)),
        (ast::Expr::Call { callee, args }, _) if args.is_empty() => match body.expression(*callee) {
            Some(ExpressionResolution::LayoutValue(value)) => Some((ScalarType::Integer(ty::IntTy::Usize), value)),
            _ => None,
        },
        (ast::Expr::Bool(value), _) => Some((ScalarType::Bool, u64::from(*value))),
        (ast::Expr::Char(value), _) => Some((ScalarType::Char, u64::from(*value))),
        _ => None,
    };
    if let Some((kind, bits)) = literal {
        let slot = params.len() + ops.len();
        ops.push(ty::defs::ScalarStep::Literal(kind, bits));
        return Ok((slot, kind));
    }
    match (syntax.expr(id), body.expression(id)) {
        (ast::Expr::Path(path), Some(ExpressionResolution::Parameter(slot)))
            if path.len() == 1 && !path[0].has_args() =>
        {
            Ok((slot, params.get(slot).and_then(|p| p.ty.scalar()).ok_or(unsupported)?))
        }
        (ast::Expr::MethodCall { recv, .. }, Some(ExpressionResolution::CeilingHalf)) => {
            let (a, kind) = scalar_const(syntax, body, params, *recv, ops, checked, path)?;
            if kind != ScalarType::Integer(ty::IntTy::U64) || ops.len() > 126 { return Err(unsupported); }
            // n - floor(n/2) is ceil(n/2), including u64::MAX.
            let half = params.len() + ops.len();
            ops.push(ty::defs::ScalarStep::HalfU64(a));
            ops.push(ty::defs::ScalarStep::Binary(BinOp::Sub, a, half));
            Ok((half + 1, kind))
        }
        (ast::Expr::Binary { op, lhs, rhs }, resolution) => {
            let (a, kind) = scalar_const(syntax, body, params, *lhs, ops, checked, path)?;
            // A short-circuited RHS may still compute a wrapped temporary,
            // but it cannot raise a failure outside its source path.
            let conditional = checked && matches!(op, BinOp::And | BinOp::Or);
            if conditional { path.push((a, *op == BinOp::And)); }
            let (b, other) = scalar_const(syntax, body, params, *rhs, ops, checked, path)?;
            if conditional { path.pop(); }
            if kind != other || ops.len() >= 128 { return Err(unsupported); }
            let op = match (*op, resolution) {
                (BinOp::And, Some(ExpressionResolution::None)) if kind == ScalarType::Bool => BinOp::BitAnd,
                (BinOp::Or, Some(ExpressionResolution::None)) if kind == ScalarType::Bool => BinOp::BitOr,
                (op @ (BinOp::BitAnd | BinOp::BitOr), Some(ExpressionResolution::PrimitiveOperands))
                    if kind == ScalarType::Bool => op,
                (BinOp::Sub, Some(ExpressionResolution::PrimitiveOperands))
                    if kind == ScalarType::Integer(ty::IntTy::U64) => BinOp::Sub,
                (op, Some(ExpressionResolution::PrimitiveOperands)) if op.is_cmp() => op,
                _ => return Err(unsupported),
            };
            if checked && op == BinOp::Sub {
                use ty::defs::ScalarStep;
                let mut emit = |step| {
                    if ops.len() >= 128 { return Err(Error::Unintegrated("constant body exceeds the instruction limit")); }
                    let index = params.len() + ops.len();
                    ops.push(step);
                    Ok(index)
                };
                let mut flag = emit(ScalarStep::Binary(BinOp::Lt, a, b))?;
                for &(predicate, expected) in path.iter() {
                    let active = if expected { predicate } else {
                        let no = emit(ScalarStep::Literal(ScalarType::Bool, 0))?;
                        emit(ScalarStep::Binary(BinOp::Eq, predicate, no))?
                    };
                    flag = emit(ScalarStep::Binary(BinOp::BitAnd, flag, active))?;
                }
                let slot = emit(ScalarStep::CheckedSubU64(a, b, flag))?;
                return Ok((slot, kind));
            }
            let slot = params.len() + ops.len();
            ops.push(ty::defs::ScalarStep::Binary(op, a, b));
            Ok((slot, if op == BinOp::Sub { kind } else { ScalarType::Bool }))
        }
        _ => Err(unsupported),
    }
}

fn single_word_attribute(program: &check::collect::Program, attr: &ast::Attr, ctxt: diag::CtxtId, key: &str, word: &str) -> bool {
    use crate::lexer::{Delim, Tok, TokenTree};
    let [name] = attr.path.as_slice() else { return false; };
    let ast::AttrInput::List(Delim::Paren, tokens) = &attr.input else { return false; };
    let [TokenTree::Token(value)] = tokens.as_slice() else { return false; };
    matches!(attr.style, ast::AttrStyle::Outer)
        && attr.span.file == diag::FileId(0) && attr.span.ctxt == ctxt
        && program.interner.get(name.name) == key
        && matches!(value.tok, Tok::Ident(symbol, false) if program.interner.get(symbol) == word)
}

fn doc_comment(program: &check::collect::Program, map: &diag::SourceMap, file: diag::FileId, attr: &ast::Attr) -> Result<DocComment, Error> {
    use crate::lexer::{Tok, TokenTree};
    let unsupported = Error::Unintegrated("attribute requires cross-crate metadata beyond a source doc comment");
    let [name] = attr.path.as_slice() else { return Err(unsupported); };
    if program.interner.get(name.name) != "doc" || !matches!(attr.style, ast::AttrStyle::Outer)
        || attr.span.file != file || attr.span.ctxt != diag::CtxtId::ROOT
    {
        return Err(unsupported);
    }
    let ast::AttrInput::List(_, tokens) = &attr.input else { return Err(unsupported); };
    let [TokenTree::Token(eq), TokenTree::Token(literal)] = tokens.as_slice() else { return Err(unsupported); };
    let Tok::DocStr(index) = literal.tok else { return Err(unsupported); };
    let Some(source) = map.text(file) else { return Err(unsupported); };
    let Some(text) = source.get(attr.span.lo as usize..literal.span.hi as usize) else { return Err(unsupported); };
    if eq.tok != Tok::Eq || !(text.starts_with("///") || text.starts_with("/**") && text.ends_with("*/")) {
        return Err(unsupported);
    }
    let comment = program.ast.strings.get(index as usize).ok_or(Error::Failed("native doc comment text is missing"))?;
    // The original lexer includes the CR in the span of a line comment.
    // Rust's normalized source ends that comment immediately before the LF.
    let end = if text.starts_with("///") && text.ends_with('\r') {
        literal.span.hi - 1
    } else {
        literal.span.hi
    };
    Ok(DocComment {
        span: diag::Span::new(attr.span.file, attr.span.lo, end),
        text: comment.clone(),
        block: text.starts_with("/**"),
    })
}

pub(crate) fn source_name(p: &check::collect::Program, flat: crate::intern::Sym) -> &str {
    let name = p.resolved.as_ref().and_then(|r| r.display_names.get(&flat)).copied().unwrap_or(flat);
    p.interner.get(name)
}

pub(crate) fn transfer_leaf(p: &check::collect::Program, flat: crate::intern::Sym) -> &str {
    source_name(p, flat).rsplit("::").next().unwrap()
}

fn snake_case(name: &str) -> bool {
    !name.is_empty() && name.bytes().enumerate().all(|(n, c)| c == b'_' || c.is_ascii_lowercase() || (n != 0 && c.is_ascii_digit()))
}

fn scalar_type(kind: ty::TyKind) -> Result<ScalarType, Error> {
    match kind {
        ty::TyKind::Int(kind) => Ok(ScalarType::Integer(kind)),
        ty::TyKind::Bool if cfg!(feature = "exclusive-native") => Ok(ScalarType::Bool),
        ty::TyKind::Char if cfg!(feature = "exclusive-native") => Ok(ScalarType::Char),
        _ => Err(Error::Unintegrated("non-scalar signature")),
    }
}

pub(crate) fn has_direct_integer_abi(kind: ty::IntTy) -> bool {
    matches!(kind.bits(), 32 | 64)
}

pub(crate) fn require_direct_integer_abi(functions: &[Function]) -> Result<(), Error> {
    if functions.iter().any(|function| {
        !matches!(function.result, ScalarType::Integer(kind) if has_direct_integer_abi(kind))
            || function.parameters.iter().any(|param| !matches!(param.ty, InputType::Value(ScalarType::Integer(kind)) if has_direct_integer_abi(kind)))
    }) {
        return Err(Error::Unintegrated("unrepresented linked integer ABI"));
    }
    Ok(())
}

pub(crate) fn require_library_scalar_abi(functions: &[Function]) -> Result<(), Error> {
    if !cfg!(feature = "exclusive-native") {
        return require_direct_integer_abi(functions);
    }
    if functions.iter().any(|function| {
        matches!(function.result, ScalarType::Integer(kind) if kind.bits() > 64)
            || function.parameters.iter().any(|param| matches!(param.ty.scalar(), Some(ScalarType::Integer(kind)) if kind.bits() > 64))
    }) {
        return Err(Error::Unintegrated("unrepresented linked integer ABI"));
    }
    Ok(())
}

/// Rust and C use different integer extension attributes for narrow values
/// on x86-64. Rust bool also uses i1 at the ABI boundary, with i8
/// storage internally. Emit both these definitions and their
/// immediate native callers through the existing LLVM scalar library path.
pub(crate) fn llvm_scalar_bodies(p: &check::collect::Program, functions: &[Function]) -> BTreeSet<def::LocalDefId> {
    let mut rust_abi: BTreeSet<_> = functions.iter().filter(|function| {
        !function.overflow.is_empty() || function.receiver.is_some() || function.result.needs_llvm_abi() || function.parameters.iter().any(|param| param.ty.borrowed()
            || matches!(param.ty, InputType::Function { .. }) || param.ty.scalar().is_some_and(|s| s.needs_llvm_abi()))
    }).map(Function::definition).collect();
    // A library can import a narrow Rust ABI even when its own signatures
    // are wide. Select only actual callers, using their checked callee IDs.
    // An unused export must never block resolution of an unrelated item.
    if !p.imported_crates.is_empty() {
        let needs_llvm = |t| matches!(p.tys.kind(t), ty::TyKind::Ref(..))
            || scalar_type(p.tys.kind(t)).is_ok_and(ScalarType::needs_llvm_abi);
        for call in functions.iter().flat_map(Function::calls) {
            let Some((&krate, _)) = p.imported_crates.iter().find(|(_, stable)| **stable == call.krate) else { continue };
            let id = def::DefId { krate, hash: call.hash };
            if let Some((params, ret, _)) = p.native_fn(id)
                && (needs_llvm(ret) || params.iter().copied().any(needs_llvm))
            {
                rust_abi.insert(*call);
            }
        }
    }
    if rust_abi.is_empty() {
        return BTreeSet::new();
    }
    functions.iter().filter(|function| {
        rust_abi.contains(&function.definition) || function.calls.iter().any(|call| rust_abi.contains(call))
    }).map(Function::local).collect()
}

#[derive(Default)]
struct BodyReads {
    callbacks: Vec<usize>,
    transfers: BTreeSet<def::DiskDefId>,
    overflow: BTreeSet<&'static str>,
    expressions: BTreeSet<u32>,
    parameters: BTreeSet<usize>,
    locals: BTreeMap<u32, bool>,
    calls: BTreeSet<def::DiskDefId>,
}

// A native block can introduce locals even when nested inside a branch.
// Binding identities come from the checked body, including shadowed names.
// Visit both branches so an edit cannot conceal a call or unused binding.
fn value_block(
    p: &check::collect::Program,
    body: &AcceptedBody,
    id: ast::BlockId,
    depth: usize,
    reads: &mut BodyReads,
) -> Result<(), Error> {
    let syntax = &p.ast;
    let block = syntax.block(id);
    if !block.inner_attrs.is_empty() || !block.tail_attrs.is_empty() {
        return Err(Error::Unintegrated("statement, block or lint-scope obligations"));
    }
    let tail = block.tail.ok_or(Error::Unintegrated("non-expression function body"))?;
    for statement in &block.stmts {
        if let ast::Stmt::Expr { expr, attrs, .. } = statement
            && attrs.is_empty() && matches!(syntax.expr(*expr), ast::Expr::If { els: None, .. }) {
            expression(p, body, *expr, depth + 1, Position::Guard, reads)?;
            continue;
        }
        let ast::Stmt::Let { pat, init: Some(init), els: None, attrs, .. } = statement else {
            return Err(Error::Unintegrated("statement or lint-scope obligations"));
        };
        let ast::Pat::Binding { name, mutable: false, by_ref: false } = syntax.pat(*pat) else {
            return Err(Error::Unintegrated("local pattern or mutation obligations"));
        };
        let name = p.interner.get(*name);
        if !attrs.is_empty() || !snake_case(name) {
            return Err(Error::Unintegrated("binding attribute or naming lint obligations"));
        }
        let local = body.binding(*pat).ok_or(Error::Unintegrated("non-primitive or unbound checked local"))?;
        expression(p, body, *init, depth, Position::Value, reads)?;
        if reads.locals.insert(local, name.starts_with('_')).is_some() {
            return Err(Error::Failed("two declarations name the same checked local"));
        }
    }
    expression(p, body, tail, depth, Position::Value, reads)?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    Value,
    Operand,
    Else,
    Guard,
    GuardExit,
}

fn expression(
    p: &check::collect::Program,
    body: &AcceptedBody,
    id: ast::ExprId,
    depth: usize,
    position: Position,
    reads: &mut BodyReads,
) -> Result<(), Error> {
    use ExpressionResolution as Resolution;
    if depth > 128 {
        return Err(Error::Unintegrated("metadata expression nesting bound"));
    }
    // rustc's UnusedParens checks statement values and call arguments.
    // Binary operands are outside that check, and the native AST already
    // preserves the grouping that determines their evaluation order.
    if p.ast.is_parenthesized(id) && position != Position::Operand {
        return Err(Error::Unintegrated("parentheses lint diagnostics"));
    }
    if !reads.expressions.insert(id.0) {
        return Err(Error::Failed("native expression ownership is duplicated"));
    }
    let actual = body.expression(id).ok_or(Error::Failed("accepted expression has no native checked result"))?;
    match p.ast.exprs.get(id.0 as usize).ok_or(Error::Failed("accepted expression is absent"))? {
        ast::Expr::Int(value, _) if *value <= u64::MAX as u128 => {}
        ast::Expr::Bool(_) | ast::Expr::Char(_) => {}
        ast::Expr::Deref(expr) if actual == Resolution::ReferenceLoad => {
            expression(p, body, *expr, depth + 1, Position::Operand, reads)?;
        }
        ast::Expr::SelfValue if actual == Resolution::Parameter(0) => { reads.parameters.insert(0); }
        ast::Expr::Field { base, .. } | ast::Expr::TupleField { base, index: 0 }
            if actual == Resolution::FirstField
            && body.expression(*base) == Some(Resolution::Parameter(0))
            && p.fn_def(body.local()).self_param.is_some() =>
        {
            expression(p, body, *base, depth + 1, Position::Operand, reads)?;
        }
        ast::Expr::If { cond, then, els: None } if position == Position::Guard => {
            // Keep both the guard and its return in the checked expression
            // inventory. The return value can itself read a binding or call
            // another function. A fallthrough branch needs separate lint
            // and reachability handling and is not admitted here.
            let guard = p.ast.block(*then);
            let unsupported = Error::Unintegrated("guard must have one unconditional return");
            if !guard.inner_attrs.is_empty() || !guard.tail_attrs.is_empty() {
                return Err(unsupported);
            }
            let exit = match (guard.stmts.as_slice(), guard.tail) {
                ([ast::Stmt::Expr { expr, attrs, .. }], None) if attrs.is_empty() => *expr,
                ([], Some(expr)) => expr,
                _ => return Err(unsupported),
            };
            if !matches!(p.ast.expr(exit), ast::Expr::Return(Some(_))) { return Err(unsupported); }
            expression(p, body, *cond, depth + 1, Position::Value, reads)?;
            expression(p, body, exit, depth + 1, Position::GuardExit, reads)?;
        }
        ast::Expr::Return(Some(value)) if position == Position::GuardExit => {
            expression(p, body, *value, depth + 1, Position::Value, reads)?;
        }
        ast::Expr::If { cond, then, els: Some(otherwise) } => {
            expression(p, body, *cond, depth + 1, Position::Value, reads)?;
            value_block(p, body, *then, depth + 1, reads)?;
            expression(p, body, *otherwise, depth + 1, Position::Else, reads)?;
        }
        ast::Expr::Block(block) if position == Position::Else => {
            value_block(p, body, *block, depth + 1, reads)?;
        }
        ast::Expr::Unary { op: ast::UnOp::Not, expr } if actual == Resolution::PrimitiveOperands => {
            expression(p, body, *expr, depth + 1, Position::Operand, reads)?;
        }
        ast::Expr::Unary { op: ast::UnOp::Neg, expr }
            if matches!(p.ast.exprs.get(expr.0 as usize), Some(ast::Expr::Int(_, _))) =>
        {
            expression(p, body, *expr, depth + 1, Position::Value, reads)?;
        }
        ast::Expr::Path(path) if path.iter().all(|segment| !segment.has_args())
            && matches!(actual, Resolution::Constant(..)) => {}
        ast::Expr::Path(path) if path.len() == 1 && !path[0].has_args() => match actual {
            Resolution::Parameter(parameter) => {
                reads.parameters.insert(parameter);
            }
            Resolution::Local(local) => {
                *reads.locals.get_mut(&local).ok_or(Error::Unintegrated("local value resolution outside the completed bindings"))? = true;
            }
            _ => return Err(Error::Unintegrated("unrepresented value resolution")),
        },
        // Short-circuit operators require bool operands and have no
        // dispatch resolution. All other operators need a primitive binding.
        ast::Expr::Binary { op, lhs, rhs }
            if match op {
                ast::BinOp::And | ast::BinOp::Or => actual == Resolution::None,
                // The native verifier must have closed the graph for this
                // generation, including every guard on a checked debit.
                ast::BinOp::Div | ast::BinOp::Rem =>
                    p.totality.get().is_some() && actual == Resolution::PrimitiveOperands,
                ast::BinOp::Add | ast::BinOp::Sub | ast::BinOp::Mul =>
                    actual == Resolution::PrimitiveOperands,
                ast::BinOp::BitAnd | ast::BinOp::BitOr | ast::BinOp::BitXor => actual == Resolution::PrimitiveOperands,
                _ => op.is_cmp() && actual == Resolution::PrimitiveOperands,
            } =>
        {
            // This is a runtime obligation, never an inferred certificate.
            // Division and remainder still require the proof above.
            if p.overflow_checks && p.totality.get().is_none() {
                match op {
                    ast::BinOp::Add => { reads.overflow.insert("add"); }
                    ast::BinOp::Sub => { reads.overflow.insert("sub"); }
                    ast::BinOp::Mul => { reads.overflow.insert("mul"); }
                    _ => {}
                }
            }
            expression(p, body, *lhs, depth + 1, Position::Operand, reads)?;
            expression(p, body, *rhs, depth + 1, Position::Operand, reads)?;
        }
        ast::Expr::MethodCall { recv, generic_args, args, .. }
            if generic_args.is_empty() && args.is_empty() && actual == Resolution::SliceQuery => {
            // Only checked views of immutable literal storage. Every node
            // still participates in expression ownership and invalidation.
            let Some((view, expr, _)) = p.ast.byte_literal_view(*recv)
                else { return Err(Error::Unintegrated("non-literal slice query")); };
            if (view != *recv && !reads.expressions.insert(recv.0))
                || !reads.expressions.insert(view.0) || !reads.expressions.insert(expr.0) {
                return Err(Error::Unintegrated("unrepresented slice backing storage"));
            }
        }
        ast::Expr::MethodCall { recv, generic_args, args, .. }
            if generic_args.is_empty() && (actual == Resolution::IntegerMethod(args.len())
                || actual == Resolution::CeilingHalf && p.totality.get().is_some()) =>
        {
            expression(p, body, *recv, depth + 1, Position::Value, reads)?;
            for argument in args {
                expression(p, body, *argument, depth + 1, Position::Value, reads)?;
            }
        }
        ast::Expr::Call { callee, args } => {
            if !reads.expressions.insert(callee.0) {
                return Err(Error::Failed("native callee expression ownership is duplicated"));
            }
            if args.is_empty() && !p.ast.is_parenthesized(*callee)
                && matches!(p.ast.expr(*callee), ast::Expr::Path(_))
                && matches!(body.expression(*callee), Some(Resolution::LayoutValue(_))) {
                return Ok(());
            }
            if let Resolution::LinearCall(template) = actual {
                if args.len() != 1 || p.ast.is_parenthesized(*callee)
                    || !matches!(p.ast.expr(*callee), ast::Expr::Path(path) if (1..=2).contains(&path.len()))
                    || !matches!(body.expression(*callee), Some(Resolution::Function(id)) if id == template) {
                    return Err(Error::Unintegrated("linear call lacks the checked template binding"));
                }
                reads.transfers.insert(template);
                return expression(p, body, args[0], depth + 1, Position::Value, reads);
            }
            if p.ast.is_parenthesized(*callee)
                || !matches!(p.ast.exprs.get(callee.0 as usize), Some(ast::Expr::Path(path)) if path.len() == 1 && !path[0].has_args())
            {
                return Err(Error::Unintegrated("indirect, generic or qualified call metadata"));
            }
            // A pointer parameter is an effectful input, never a local
            // definition or evidence that the callback is pure.
            if let (Some(Resolution::Parameter(slot)), Resolution::Indirect) = (body.expression(*callee), actual) {
                let ty = p.fn_info(body.local()).params.get(slot).ok_or(Error::Failed("missing callback parameter"))?;
                if !matches!(p.tys.kind(*ty), ty::TyKind::FnPtr(s) if p.tys.tys_of(p.tys.sig(s).value.inputs).len() == args.len())
                    || p.totality.get().is_some() {
                    return Err(Error::Unintegrated("callback signature or effect proof"));
                }
                reads.parameters.insert(slot);
                reads.callbacks.push(slot);
                for argument in args { expression(p, body, *argument, depth + 1, Position::Value, reads)?; }
                return Ok(());
            }
            let function = match (body.expression(*callee), actual) {
                (Some(Resolution::Function(function)), _) => function,
                // The native checker's direct imported call records the
                // binding on the call node, with the original callee path.
                (_, Resolution::ImportedFunction(function)) => function,
                _ => return Err(Error::Unintegrated("call lacks an actual native function resolution")),
            };
            reads.calls.insert(function);
            for argument in args {
                expression(p, body, *argument, depth + 1, Position::Value, reads)?;
            }
        }
        _ => return Err(Error::Unintegrated("body operation or applicable lint completion")),
    }
    Ok(())
}
