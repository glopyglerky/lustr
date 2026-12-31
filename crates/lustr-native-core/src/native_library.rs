//! Retained scalar library handoff from the native driver. This owns neither a
//! second frontend nor Rust metadata. The caller receives completed native facts
//! and per-function objects from the same Session.
#[path = "native_completion.rs"]
pub(crate) mod completion;
#[path = "library_history.rs"]
pub(crate) mod history;
use crate::{ast, check, cgen, def, diag, intern, ir, lexer};
use crate::driver::{Request, Response, Session, SessionKey};
use crate::ty::TyIntern;
use super::session::{Caches, Front};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use completion::{AcceptedBody, ExpressionResolution as Resolution, Function};

#[cfg(feature = "native-qualification")]
pub(crate) use super::mixed::total as total_scalar_body;

struct StoredBody { body_hash: u64, head_hash: u64, origin: Option<diag::Span>, facts: AcceptedBody }
#[derive(Clone)]
pub(crate) struct Object {
    pub definition: def::DiskDefId,
    pub symbol: String,
    pub source_text: Arc<str>,
    pub uses_llvm: bool,
    pub compiled_with_clang: bool,
    pub bytes: Arc<Vec<u8>>,
    pub serial: u64,
}
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub generation: u64,
    pub rust_debug: bool,
    pub source: Arc<str>,
    pub functions: Arc<Vec<Function>>,
    pub types: Option<Arc<completion::Types>>,
    pub objects: Vec<(Arc<Object>, bool)>,
    pub extern_symbols: BTreeMap<def::DiskDefId, String>,
    pub checked: Vec<def::DiskDefId>,
    pub generated: Vec<def::DiskDefId>,
}
#[derive(Default)]
pub(crate) struct State {
    bodies: BTreeMap<def::DiskDefId, StoredBody>,
    completed: Option<(u64, Completed)>,
    objects: BTreeMap<String, Arc<Object>>,
    by_definition: BTreeMap<def::DiskDefId, (u64, Arc<Object>)>,
    code_generation: BTreeMap<def::DiskDefId, u64>,
    next_code: u64,
    history_policy:history::Policy,
    history_dirty:bool,
    current_definitions:BTreeSet<def::DiskDefId>,
    object_used:BTreeMap<u64,u64>,
    identity_used:BTreeMap<def::DiskDefId,u64>,
    published:Option<Snapshot>,
    pub(crate) history:History,

    pub(crate) generation: u64,
    pub(crate) next_object: u64,
    pub(crate) compiled_objects: usize,
    pub(crate) reused_objects: usize,
    pub(crate) generated: Vec<def::DiskDefId>,
    pub source: Arc<str>,
    pub checked: Vec<def::DiskDefId>,
    pub(crate) standard: bool,
    pub(crate) checked_names: BTreeMap<def::DiskDefId,String>,
    pub snapshot: Option<Snapshot>,
    pub(crate) dependency_lint_ready: bool,
    pub(crate) extern_used_on_error: bool,
}

#[derive(Clone)]
pub(crate) struct Completed {
    pub functions: Arc<Vec<Function>>,
    definition_inputs: Arc<BTreeSet<def::DiskDefId>>,
    import_routes: Arc<BTreeSet<def::StableCrateHash>>,
    types: Option<Arc<completion::Types>>,
}

#[derive(Default)]
pub(crate) struct History {
    pub active_objects:usize, pub inactive_objects:usize, pub inactive_object_bytes:usize,
    pub active_definitions:usize, pub inactive_definitions:usize, pub inactive_definition_bytes:usize,
    pub evicted_object_serials:Vec<u64>, pub retired_definition_ids:Vec<def::DiskDefId>,
}
impl StoredBody {
    fn bytes(&self)->usize {
        std::mem::size_of::<Self>()+self.facts.expressions.capacity()*std::mem::size_of::<Resolution>()
            +std::mem::size_of_val(&*self.facts.bindings)
            +self.facts.lowered_callbacks.capacity()*std::mem::size_of::<usize>()
            +(self.facts.lowered_calls.as_ref().map_or(0,BTreeSet::len)+self.facts.generated_uses.as_ref().map_or(0,BTreeSet::len))*std::mem::size_of::<def::DiskDefId>()
    }
}
impl Session {
    /// The mode is fixed before the first native request. No existing checked
    /// cache or image can be promoted to library proof state after the fact.
    pub(crate) fn scalar_library(obj_dir: PathBuf, key: SessionKey) -> Result<Self, String> {
        if key.krate.target_kind != "lib" || key.krate.manifest_path.is_some() && key.library.is_none()
            || !key.profile.panic_abort || key.target_triple != "x86_64-unknown-linux-gnu"
            || crate::protocol::host_triple() != "x86_64-unknown-linux-gnu"
            || crate::image::state_dir().is_some() || std::env::var_os("LUST_FRONT_ARENA").is_some() {
            return Err("retained scalar library requires its fixed single-file Linux x64 abort context".into());
        }
        let mut session = Self::new(obj_dir, true, key);
        session.caches.library = Some(State{history_policy:history::policy()?,..Default::default()});
        session.caches.output = super::OutputKind::Standalone;
        // This first join retains immutable object bytes inside the Session.
        // Disk image/object restoration needs a separately qualified proof key.
        session.cache_tried = true;
        Ok(session)
    }
    pub(crate) fn library_state(&self) -> Option<&State> { self.caches.library.as_ref() }
    pub(crate) fn configure_library_history(&mut self,policy:history::Policy) {
        if let Some(state)=&mut self.caches.library {
            state.history_policy=policy;state.history.evicted_object_serials.clear();state.history.retired_definition_ids.clear();
            state.dependency_lint_ready=false;
            state.extern_used_on_error=false;
        }
    }
    pub(crate) fn prune_library_history(&mut self) {prune(&self.front,&mut self.caches);}
    /// Called only after durable publication (or exact existing output reuse).
    /// Maintenance is infallible and cannot turn a committed output into a
    /// claimed pre-publication failure.
    pub(crate) fn library_published(&mut self) {
        if let Some(state)=&mut self.caches.library {
            let identity = |snapshot: &Snapshot| (snapshot.generation, snapshot.rust_debug);
            if state.published.as_ref().map(identity) != state.snapshot.as_ref().map(identity) {
                state.published=state.snapshot.clone();state.history_dirty=true;
            }
        }
        self.prune_library_history();
    }
}
/// Public contexts are validated before reading or preparing source. The
/// constructor derives the mode from the same key, including after every reset.
pub(crate) fn request_supported(req: &Request) -> bool {
    let Some(key) = &req.session.library else { return req.library_options == crate::protocol::LibraryOptions::default(); };
    key.valid() && key.source_path == req.file
        && key.valid_output(&req.out, req.cmd == crate::protocol::Cmd::Check, req.library_options)
        && req.session.krate.target_kind == key.target_kind()
        && key.matches_target_name(&req.session.krate.target_name)
        && (!key.custom_test || req.session.krate.test)
        && (!key.standalone || (req.session.krate.manifest_path.is_none() && !req.session.krate.test))
        && (!req.session.krate.test || (key.is_executable() && (key.custom_test || !req.session.profile.panic_abort)))
        && req.session.target_triple == crate::protocol::library_contract::TARGET
        && crate::protocol::host_triple() == crate::protocol::library_contract::TARGET
        && !req.debug && !req.cc && !req.harness && req.emit_c.is_none() && req.run_args.is_none()
        && crate::image::state_dir().is_none() && std::env::var_os("LUST_FRONT_ARENA").is_none()
}
impl State {
    pub(crate) fn completed_functions(&self) -> Option<&[Function]> {
        let (generation, definitions) = self.completed.as_ref()?;
        (*generation == self.generation).then_some(definitions.functions.as_slice())
    }

    pub(crate) fn definition_inputs(&self) -> impl Iterator<Item = def::DiskDefId> + '_ {
        self.completed.iter().filter(|(generation, _)| *generation == self.generation)
            .flat_map(|(_, definitions)| definitions.definition_inputs.iter().copied())
    }

    pub(crate) fn import_routes(&self) -> impl Iterator<Item = def::StableCrateHash> + '_ {
        self.completed.iter().filter(|(generation, _)| *generation == self.generation)
            .flat_map(|(_, definitions)| definitions.import_routes.iter().copied())
    }

    pub(crate) fn completed_types(&self) -> Option<&completion::Types> {
        let (generation, definitions) = self.completed.as_ref()?;
        if *generation != self.generation { return None; }
        definitions.types.as_deref()
    }

    pub(crate) fn function_name(&self, id:def::DiskDefId)->Option<&str> {
        self.checked_names.get(&id).map(String::as_str).or_else(||self.completed_functions()?.iter().find(|f|f.definition()==id).map(|f|f.name()))
    }
    pub(super) fn begin(&mut self, source: &str) {
        self.source = Arc::from(source);
        self.checked.clear(); self.checked_names.clear(); self.generated.clear(); self.compiled_objects=0; self.reused_objects=0;
        self.snapshot = None;
        self.dependency_lint_ready = false;
        self.extern_used_on_error = false;
        self.history.evicted_object_serials.clear();self.history.retired_definition_ids.clear();
    }
    pub(super) fn changed(&mut self) { self.generation += 1; self.history_dirty=true; }
    pub(super) fn current(&mut self,ids:impl Iterator<Item=def::DiskDefId>) {
        let current:BTreeSet<_>=ids.collect();
        if current!=self.current_definitions {self.current_definitions=current;self.history_dirty=true;}
    }
    fn prune(&mut self)->Vec<def::DiskDefId>{
        if !self.history_dirty{return Vec::new();}
        self.history_dirty=false;
        let mut protected_ids=self.current_definitions.clone();
        let mut protected_objects:BTreeSet<_>=self.by_definition.iter().filter(|(id,_)|self.current_definitions.contains(*id))
            .map(|(_,(_,object))|object.serial).collect();
        if let Some(published)=&self.published {
            protected_ids.extend(published.functions.iter().map(Function::definition));
            protected_objects.extend(published.objects.iter().map(|(object,_)|object.serial));
        }
        if let Some(snapshot)=&self.snapshot {
            protected_objects.extend(snapshot.objects.iter().map(|(object,_)|object.serial));
        }
        for id in &self.current_definitions {self.identity_used.insert(*id,self.generation);}
        for serial in &protected_objects {self.object_used.insert(*serial,self.generation);}
        let object_bytes=|key:&String,object:&Object|key.capacity()+object.source_text.len()+object.bytes.capacity()+object.symbol.capacity()+std::mem::size_of::<Object>();
        let inactive:Vec<_>=self.objects.iter().filter(|(_,o)|!protected_objects.contains(&o.serial))
            .map(|(key,o)|(key.clone(),*self.object_used.get(&o.serial).unwrap_or(&0),object_bytes(key,o))).collect();
        for key in history::victims(inactive,self.history_policy) {
            if let Some(object)=self.objects.remove(&key) {
                self.history.evicted_object_serials.push(object.serial);self.object_used.remove(&object.serial);
                self.by_definition.retain(|_,(_,held)|held.serial!=object.serial);
            }
        }
        let identities:BTreeSet<_>=self.bodies.keys().chain(self.by_definition.keys()).chain(self.code_generation.keys()).copied().collect();
        let identity_bytes=|id:&def::DiskDefId|self.bodies.get(id).map_or(0,StoredBody::bytes)
            +usize::from(self.by_definition.contains_key(id))*std::mem::size_of::<(def::DiskDefId,u64,Arc<Object>)>()
            +usize::from(self.code_generation.contains_key(id))*std::mem::size_of::<(def::DiskDefId,u64)>();
        let inactive:Vec<_>=identities.iter().filter(|id|!protected_ids.contains(*id))
            .map(|id|(*id,*self.identity_used.get(id).unwrap_or(&0),identity_bytes(id))).collect();
        let retired=history::victims(inactive,self.history_policy);
        for id in &retired {
            self.bodies.remove(id);self.by_definition.remove(id);self.code_generation.remove(id);self.identity_used.remove(id);
        }
        self.history.retired_definition_ids.extend(retired.iter().copied());
        self.history.active_objects=self.objects.values().filter(|o|protected_objects.contains(&o.serial)).count();
        self.history.inactive_objects=self.objects.len()-self.history.active_objects;
        self.history.inactive_object_bytes=self.objects.iter().filter(|(_,o)|!protected_objects.contains(&o.serial)).map(|(k,o)|object_bytes(k,o)).sum();
        let identities:BTreeSet<_>=self.bodies.keys().chain(self.by_definition.keys()).chain(self.code_generation.keys()).copied().collect();
        self.history.active_definitions=identities.iter().filter(|id|protected_ids.contains(*id)).count();
        self.history.inactive_definitions=identities.len()-self.history.active_definitions;
        self.identity_used.retain(|id,_|identities.contains(id));
        let object_serials:BTreeSet<_>=self.objects.values().map(|o|o.serial).collect();
        self.object_used.retain(|serial,_|object_serials.contains(serial));
        self.history.inactive_definition_bytes=identities.iter().filter(|id|!protected_ids.contains(*id)).map(|id|
            self.bodies.get(id).map_or(0,StoredBody::bytes)
                +usize::from(self.by_definition.contains_key(id))*std::mem::size_of::<(def::DiskDefId,u64,Arc<Object>)>()
                +usize::from(self.code_generation.contains_key(id))*std::mem::size_of::<(def::DiskDefId,u64)>()).sum();
        retired
    }
}

fn prune(front:&Front,caches:&mut Caches) {
    let Some(state)=&mut caches.library else{return;};
    for id in state.prune() {
        // Retire the joined native verdict with its metadata facts. A later
        // reintroduction enters the existing worklist once; stale accepted
        // slots cannot bypass checking after their facts were evicted.
        if let Some(&slot)=front.slot_of.get(&id) {
            let slot=slot as usize;
            if let Some(ok)=caches.ok.get_mut(slot){*ok=false;}
            if let Some(output)=caches.has_out.get_mut(slot){*output=false;}
            if let Some(ir)=caches.slot_ir.get_mut(slot){*ir=None;}
            if let Some(reads)=caches.slot_reads.get_mut(slot){*reads=None;}
            if let Some(output)=caches.out.get_mut(slot){*output=cgen::FnOut::default();}
        }
    }
}

/// Parse the original crate. An explicit no_std policy is consumed as syntax
/// and kept in the AST with its original span.
pub(crate) fn parse_root(l: &lexer::Lexed, i: &intern::Interner, k: &intern::Known, standard: bool) -> Result<ast::Ast, diag::Diag> {
    let t = &l.tokens;
    let inner_attr = |at| matches!(t.get(at..), Some([pound, bang, ..])
        if pound.tok == lexer::Tok::Pound && bang.tok == lexer::Tok::Bang);
    let complement_attr = |at: usize| {
        diag::not_yet("L0508", t[at].span, "this library's crate attribute").requiring_rust_complement()
    };
    let policy = crate::parser::library_policy(l, i);
    let start = policy.tokens;
    if standard && inner_attr(start) {
        return Err(complement_attr(start));
    }
    if !standard && !policy.no_std {
        return Err(diag::Diag::new("L0508", t.first().map_or(diag::Span::default(), |token| token.span),
            "native library requires its original #![no_std] root policy", "Retain the original crate policy."));
    }
    // Generic roots participate in the same collection and checking as
    // methods. Only the reconciled declarations can decide whether all
    // template and instance obligations have an encoding.
    crate::parser::parse_library(l, i, k, policy)
}

// An exact builtin resolution, never a method's spelling. These operations
// cannot panic on any input and need no additional runtime symbol.
pub(super) fn total_integer_method(builtin: check::Builtin) -> Option<usize> {
    use check::Builtin::*;
    match builtin {
        WrappingNeg => Some(0),
        WrappingAdd | WrappingSub | WrappingMul | WrappingShl | WrappingShr | RotateLeft | RotateRight => Some(1),
        _ => None,
    }
}

/// A nonzero literal divisor and unsigned receiver are both essential.
/// Match the actual checked builtin's operands, never its source spelling.
pub(super) fn ceiling_half(args: &[ir::Operand]) -> bool {
    matches!(args, [_, ir::Operand::Const(ir::Const::Int(2, crate::ty::IntTy::U64))])
}

pub(super) fn source_function(p: &check::collect::Program, id: def::LocalDefId) -> bool {
    matches!(p.fns[id.0 as usize].loc, check::collect::FnLoc::Item(_) | check::collect::FnLoc::Impl(..))
        && p.gx.fn_class.get(id.0 as usize) == Some(&check::generics::FnClass::Plain)
        && p.fn_shipped_crate(id).is_none()
}

pub(super) fn capture(p: &check::collect::Program, id: def::LocalDefId, checked: &check::Checked<'_>) -> AcceptedBody {
    // Capture the request while visiting the actual checked resolutions.
    // An ordinary library need not walk the IR again to discover arithmetic.
    let mut needs_totality = p.fns[id.0 as usize].is_const;
    let mut expressions: Vec<_> = checked.expr_res.iter().enumerate().map(|(offset, resolution)| match resolution {
        check::Res::None if p.fns[id.0 as usize].is_const
            && matches!(p.ast.exprs.get(checked.expr_base as usize + offset), Some(ast::Expr::Int(..))) =>
        {
            let expr = ast::ExprId(checked.expr_base + offset as u32);
            match checked.tys.kind(checked.ty(expr)) {
                crate::ty::TyKind::Int(int) if int.bits() <= 64 => Resolution::LiteralInteger(int),
                _ => Resolution::Other,
            }
        }
        check::Res::None if checked.const_exprs[offset].is_some()
            && matches!(p.ast.exprs.get(checked.expr_base as usize + offset), Some(ast::Expr::Path(_))) =>
        {
            // The checker's value and Sig read belong to this exact body
            // generation. A const path is never resolved again by spelling.
            let expr = ast::ExprId(checked.expr_base + offset as u32);
            checked.const_value(expr).and_then(|value|
                completion::checked_constant(checked.tys.kind(checked.ty(expr)), value)
            ).unwrap_or(Resolution::Other)
        }
        check::Res::None if matches!(p.ast.exprs.get(checked.expr_base as usize + offset),
            Some(ast::Expr::Deref(arg)) if matches!(checked.tys.kind(checked.ty(*arg)),
                crate::ty::TyKind::Ref(_, _, inner) if matches!(checked.tys.kind(inner),
                    crate::ty::TyKind::Bool | crate::ty::TyKind::Char | crate::ty::TyKind::Int(_)))) => Resolution::ReferenceLoad,
        // Only the checker can authorize a folded layout query. It has
        // already recorded the transitive layout dependencies for reuse.
        check::Res::Indirect => Resolution::Indirect,
        check::Res::ConstUsize(value) => Resolution::LayoutValue(*value),
        check::Res::None => Resolution::None,
        check::Res::Local(local) => checked.param_locals.iter().position(|param|param==local).map_or(Resolution::Local(*local),Resolution::Parameter),
        check::Res::Fn(function) if (function.0 as usize)<p.fns.len() => Resolution::Function(p.disk_id(*function)),
        check::Res::NativeFn(definition) | check::Res::NativeMethod { def: definition, .. } => p.native_fn(*definition)
            .map_or(Resolution::Other, |(_, _, linkage)| Resolution::ImportedFunction(linkage.id)),
        check::Res::Field { derefs: 0, index: 0 } => Resolution::FirstField,
        check::Res::Field { derefs: 1, index: 0 } if p.fn_def(id).self_param.as_ref()
            .is_some_and(|s| matches!(s.kind, ast::SelfKind::Ref | ast::SelfKind::RefMut)) => Resolution::FirstField,
        check::Res::Bin { ld:0,rd:0 } => {
            let scalar = |expr| match checked.tys.kind(checked.ty(expr)) {
                // Operand resolution also feeds metadata-only checks. The
                // linked ABI is validated separately before object generation.
                crate::ty::TyKind::Bool | crate::ty::TyKind::Char | crate::ty::TyKind::Int(_) => true,
                _ => false,
            };
            match p.ast.exprs.get(checked.expr_base as usize + offset) {
                Some(ast::Expr::Binary { op, lhs, rhs }) if scalar(*lhs) && scalar(*rhs) => {
                    needs_totality |= matches!(op, ast::BinOp::Add | ast::BinOp::Sub | ast::BinOp::Div | ast::BinOp::Rem);
                    Resolution::PrimitiveOperands
                }
                Some(ast::Expr::Unary { expr, .. }) if scalar(*expr) => Resolution::PrimitiveOperands,
                _ => Resolution::Other,
            }
        }
        check::Res::BuiltinMethod { b: check::Builtin::SliceLen | check::Builtin::SliceIsEmpty, .. } =>
            Resolution::SliceQuery,
        check::Res::BuiltinMethod { b: check::Builtin::DivCeil, derefs: 0, autoref: check::Autoref::None } => {
            match p.ast.exprs.get(checked.expr_base as usize + offset) {
                Some(ast::Expr::MethodCall { recv, args, .. })
                    if checked.tys.kind(checked.ty(*recv)) == crate::ty::TyKind::Int(crate::ty::IntTy::U64)
                        && matches!(args.as_slice(), [arg] if matches!(p.ast.expr(*arg), ast::Expr::Int(2, _)))
                    => {
                        needs_totality = true;
                        Resolution::CeilingHalf
                    }
                _ => Resolution::Other,
            }
        }
        check::Res::BuiltinMethod { b, derefs: 0, autoref: check::Autoref::None }
            if let Some(arity) = total_integer_method(*b) =>
        {
            match p.ast.exprs.get(checked.expr_base as usize + offset) {
                Some(ast::Expr::MethodCall { recv, .. })
                    if matches!(checked.tys.kind(checked.ty(*recv)), crate::ty::TyKind::Int(ty) if ty.bits() <= 64)
                    => Resolution::IntegerMethod(arity),
                _ => Resolution::Other,
            }
        }
        _ => Resolution::Other,
    }).collect();
    for &(call, template) in &checked.linear_calls {
        expressions[(call.0 - checked.expr_base) as usize] = Resolution::LinearCall(p.disk_id(template));
    }
    let bindings = checked.pat_res.iter().zip(&checked.pat_ty).map(|(resolution, ty)| match resolution {
        check::PatRes::Binding { local, mode: check::BindMode::Move }
            if matches!(checked.tys.kind(*ty), crate::ty::TyKind::Int(int) if int.bits() <= 64)
                || matches!(checked.tys.kind(*ty), crate::ty::TyKind::Bool | crate::ty::TyKind::Char) => Some(*local),
        _ => None,
    }).collect();
    AcceptedBody { local:id,definition:p.disk_id(id),body:p.fn_def(id).body.unwrap(),needs_totality,expr_base:checked.expr_base,
        expressions:Arc::new(expressions),pat_base:checked.pat_base,bindings,lowered_callbacks:Vec::new(),lowered_calls:None,generated_uses:None }
}
pub(super) fn lowered(p: &check::collect::Program, facts: &mut AcceptedBody, body: &ir::Body<'_>) {
    let mut calls = Some(BTreeSet::new());
    // Lowering snapshots the pointer before evaluating its arguments.
    // Only build this index for bodies with an actual indirect call.
    let mut sources = None;
    facts.lowered_callbacks.clear();
    for block in &body.blocks {
        if let ir::Terminator::Call { target, ref args, .. } = block.term {
            match target {
                ir::CallTarget::Fn(id) if (id.0 as usize)<p.fns.len() => { if let Some(c)=&mut calls { c.insert(p.disk_id(id)); } }
                ir::CallTarget::NativeFn(definition) => {
                    if let Some((_, _, linkage)) = p.native_fn(definition) {
                        if let Some(edges) = &mut calls { edges.insert(linkage.id); }
                    } else { calls = None; }
                }
                ir::CallTarget::Indirect(temp) => {
                    let origins = sources.get_or_insert_with(|| {
                        let mut copies = BTreeMap::new();
                        for stmt in body.blocks.iter().flat_map(|b| &b.stmts) {
                            if let ir::StmtKind::Assign(dst, value) = &stmt.kind {
                                let slot = match value {
                                    ir::Rvalue::Use(ir::Operand::Copy(src)) if src.proj.is_empty() && dst.proj.is_empty()
                                        && (1..=body.arg_count).contains(&(src.local as usize)) => Some(src.local as usize - 1),
                                    _ => None,
                                };
                                copies.entry(dst.local).and_modify(|v| *v = None).or_insert(slot);
                            }
                        }
                        copies
                    });
                    if let Some(&Some(slot)) = origins.get(&temp)
                        && let Some(&param) = p.fn_info(facts.local()).params.get(slot)
                        && matches!(p.tys.kind(param), crate::ty::TyKind::FnPtr(s) if p.tys.tys_of(p.tys.sig(s).value.inputs).len() == args.len())
                        && body.locals.get(temp as usize).is_some_and(|l| l.ty == param) {
                        facts.lowered_callbacks.push(slot);
                    } else { calls = None; }
                }
                ir::CallTarget::Builtin(check::Builtin::SliceLen | check::Builtin::SliceIsEmpty) if args.len() == 1 => {}
                // These operations lower to integer expressions in the native
                // emitter. They add no source-function edge to the archive.
                ir::CallTarget::Builtin(check::Builtin::DivCeil) if ceiling_half(args) => {}
                ir::CallTarget::Builtin(builtin) if total_integer_method(builtin).is_some() => {}
                _ => calls = None,
            }
        }
    }
    facts.lowered_callbacks.sort_unstable();
    facts.lowered_calls=calls;
}
// FnDef has only a name span. IR rebinding needs the complete function item
// interval, including its body. Other declaration locations stay unrepresented
// here and remain subject to the existing metadata completion refusal.
fn function_span(p: &check::collect::Program, id: def::LocalDefId) -> Option<diag::Span> {
    match p.fns.get(id.0 as usize)?.loc {
        check::collect::FnLoc::Item(index) => Some(p.ast.items.get(index as usize)?.span),
        check::collect::FnLoc::Impl(..) => {
            let f = p.fn_def(id);
            Some(diag::Span { hi: p.ast.block(f.body?).span.hi, ..f.name_span })
        }
        _ => None,
    }
}

pub(super) fn store(p: &check::collect::Program, state: &mut State, facts: AcceptedBody, body_hash: u64, head_hash: u64) {
    let origin = function_span(p, facts.local());
    state.history_dirty=true;
    state.bodies.insert(facts.definition(),StoredBody {body_hash,head_hash,origin,facts});
}

/// Rebind the original native structural IR using the same validated body/head
/// and read-set ownership as the native worklist. Only original spans inside
/// the unchanged function move; no parser, checker or lowerer runs again.
pub(super) fn rebuild<'p>(p:&'p check::collect::Program, id:def::LocalDefId, front:&Front, caches:&Caches,
    map:&diag::SourceMap, line:u32)->Option<ir::Body<'p>> {
    let state=caches.library.as_ref()?; let disk=p.disk_id(id);let slot=front.fn_slot[id.0 as usize] as usize;
    let stored=state.bodies.get(&disk)?;
    if caches.ok.get(slot)!=Some(&true) || stored.body_hash!=front.slot_hash[slot] || stored.head_hash!=front.slot_head[slot] {return None;}
    let cached=caches.slot_ir.get(slot)?.as_ref()?;
    let mut body=super::ir_cache::rebuild(p,cached,id)?;
    let origin = stored.origin?;
    let current = function_span(p, id)?;
    if current.file!=origin.file || current.ctxt!=origin.ctxt
        || current.hi.checked_sub(current.lo)?!=origin.hi.checked_sub(origin.lo)? {return None;}
    let shift=|span:&mut diag::Span|->Option<()> {
        if *span==diag::Span::default(){return Some(());}
        if span.file!=origin.file || span.ctxt!=origin.ctxt || span.lo<origin.lo || span.hi>origin.hi {return None;}
        span.lo=current.lo.checked_add(span.lo.checked_sub(origin.lo)?)?;
        span.hi=current.lo.checked_add(span.hi.checked_sub(origin.lo)?)?;
        Some(())
    };
    for block in &mut body.blocks {
        for statement in &mut block.stmts {shift(&mut statement.span)?;}
        shift(&mut block.term_span)?;
    }
    (super::ir_cache::ir_fingerprint(p,&body,map,line)==cached.ir_fp).then_some(body)
}

/// A single checked generation. Slots index retained facts, local IDs index
/// this Program and disk IDs survive collection-order changes. No consumer
/// may treat the ordinal in this vector as any of those identities.
pub(super) struct ProviderBody {
    pub local: def::LocalDefId,
    pub definition: def::DiskDefId,
    pub slot: usize,
    pub head: u64,
    pub body: u64,
}

pub(super) struct Declarations {
    pub providers: Vec<ProviderBody>,
    pub unsupported: Option<&'static str>,
    inventory: Box<completion::Inventory>,
    scanned: usize,
}

impl Declarations {
    pub(super) fn transfers(&self) -> &[def::LocalDefId] { self.inventory.transfers() }

    pub(super) fn needs_totality(&self, state: &State) -> bool {
        self.unsupported.is_none() && self.providers.iter().any(|f| {
            state.bodies.get(&f.definition).is_some_and(|stored| {
                stored.head_hash == f.head && stored.body_hash == f.body && stored.facts.needs_totality
            })
        })
    }
}

pub(super) fn declarations(p: &check::collect::Program, front: &Front, source: &str, scanned: usize)
    -> Result<Declarations, completion::Error> {
    use completion::Error::Failed;
    if front.fn_loc.len() != scanned || front.fn_slot.len() != p.fns.len() {
        return Err(Failed("native scan or collected slot inventory changed"));
    }
    let (inventory, locals) = completion::Inventory::reconcile(p, &front.fn_loc)?;
    let unsupported = inventory.unsupported(p, source, locals.len());
    let providers = locals.into_iter().map(|local| {
        let slot = front.fn_slot[local.0 as usize] as usize;
        let definition = p.disk_id(local);
        if front.slot_of.get(&definition).map(|&s| s as usize) != Some(slot) {
            return Err(Failed("native declaration slot identity changed"));
        }
        Ok(ProviderBody {
            local, definition, slot,
            head: *front.slot_head.get(slot).ok_or(Failed("missing declaration head"))?,
            body: *front.slot_hash.get(slot).ok_or(Failed("missing declaration body"))?,
        })
    }).collect::<Result<Vec<_>, _>>()?;
    Ok(Declarations { providers, unsupported, inventory, scanned })
}

/// Folded values leave no relocation. Preserve the actual provider of
/// every checked constant and const function read, including aliases.
fn definition_reads(
    p: &check::collect::Program, reads: &crate::driver::graph::Reads, keys: &crate::driver::graph::ReadKeys,
    inputs: &mut BTreeSet<def::DiskDefId>,
) {
    inputs.extend(reads.imported(keys, p).map(|id| def::DiskDefId {
        krate: p.imported_crates[&id.krate], hash: id.hash,
    }));
}

pub(super) fn complete(p: &check::collect::Program, map: &diag::SourceMap, source: &str, caches: &Caches, verified: u64, declarations: Declarations)
    -> Result<Completed, completion::Error> {
    let state=caches.library.as_ref().ok_or(completion::Error::Failed("missing library session"))?;
    let Declarations { providers, unsupported, inventory, scanned } = declarations;
    // Validate all retained provider facts, even for a wider crate that
    // still requires additional forms of metadata. Never renumber locals.
    let cached = state.completed.as_ref().filter(|(generation, _)| *generation == state.generation);
    // Every generation must pass the same identity and read checks. Only
    // fresh representable generations need cloned body or dependency facts.
    let materialize = cached.is_none() && unsupported.is_none();
    let mut bodies = if materialize { Vec::with_capacity(providers.len()) } else { Vec::new() };
    let mut definition_inputs = BTreeSet::new();
    let track_inputs = materialize && !p.imported_crates.is_empty();
    if track_inputs && p.const_defs.iter().any(|id| id.krate == p.krate) {
        // Initializer checks store unfrozen reads under the original AST
        // location. Never reuse a declaration without its checked inputs.
        let mut checked = BTreeSet::new();
        for (loc, reads) in &p.const_body_reads {
            if let check::collect::FnLoc::ConstItem(index) = *loc {
                if !checked.insert(index) {
                    return Err(completion::Error::Failed("duplicate constant initializer read set"));
                }
                definition_reads(p, reads, crate::driver::graph::ReadKeys::none(), &mut definition_inputs);
            }
        }
        for index in inventory.constant_items() {
            if !checked.contains(index) {
                return Err(completion::Error::Unintegrated("missing checked constant initializer reads"));
            }
        }
    }
    for ProviderBody { local: id, definition: disk, slot, head, body } in providers {
        let f = &p.fns[id.0 as usize];
        let stored=state.bodies.get(&disk).ok_or(completion::Error::Failed("native retained body has no checked metadata facts"))?;
        if caches.ok.get(slot)!=Some(&true) || caches.slot_reads.get(slot).and_then(Option::as_ref)
            .is_none_or(|r|r.verified[usize::from(p.gx.walk_instances)]!=verified)
            || stored.body_hash != body || stored.head_hash != head {
            return Err(completion::Error::Failed("native retained metadata facts do not match the current validated body reads"));
        }
        if track_inputs {
            definition_reads(p, caches.slot_reads[slot].as_ref().unwrap(), &caches.read_keys, &mut definition_inputs);
        }
        let f=f.def(&p.ast);
        if stored.facts.expressions.len()!=f.exprs.1.saturating_sub(f.exprs.0) as usize {
            return Err(completion::Error::Failed("native retained expression range changed without a check"));
        }
        if stored.facts.bindings.len()!=f.pats.1.saturating_sub(f.pats.0) as usize {
            return Err(completion::Error::Failed("native retained pattern range changed without a check"));
        }
        let body = f.body.ok_or(completion::Error::Unintegrated("bodyless function metadata"))?;
        if !materialize { continue; }
        let mut current=stored.facts.clone(); current.local=id;
        current.body=body;
        current.expr_base=f.exprs.0;
        current.pat_base=f.pats.0;
        bodies.push(current);
    }
    if let Some(reason) = unsupported {
        return Err(completion::Error::UnintegratedInventory {
            reason, files: map.file_count(), scanned, collected: p.fns.len(), inventory,
        });
    }
    if let Some((_, definitions)) = cached {
        return Ok(definitions.clone());
    }
    let types = completion::complete_types(&inventory, p, map, source)?.map(Arc::new);
    // An exported dependency is live even in a code-free library.
    if let Some(completion::Types::Items { reexports, .. }) = types.as_deref() {
        for export in reexports {
            if let completion::ExportTarget::ImportedItem(id) = export.target {
                definition_inputs.insert(id);
            }
        }
    }
    // The original parser starts a plain parameter's span at its name token
    // (parser.rs: plain parameter branch), retaining that token's context.
    // Completion excludes patterns, attributes, mutation and non-ASCII source.
    // This validates that exact AST-bound interval; it does not search/lex.
    let identifier=|name,span:diag::Span| {
        let name=p.interner.get(name);
        let hi=span.lo.checked_add(name.len().try_into().ok()?)?;
        let text = if span.file == diag::FileId(0) { source } else { map.text(span.file)? };
        (hi<=span.hi && text.get(span.lo as usize..hi as usize)==Some(name))
            .then_some(diag::Span {hi,..span})
    };
    let functions = completion::complete(completion::View {program:p,source,map,bodies:&bodies,identifier:&identifier},
        Some(&inventory), types.as_deref())?;
    // An extern path can first cross a facade before reaching the original
    // definition. Retain both the import route and the definition owner.
    let import_routes = p.resolved.iter().flat_map(|tables| tables.executable_import_uses.iter().flatten())
        .chain(&p.const_imports)
        .chain(p.ast.export_routes.iter().filter_map(|(_, owner)| owner.as_ref()))
        .filter_map(|id| p.imported_crates.get(id).copied()).collect();
    Ok(Completed { functions: Arc::new(functions), types, definition_inputs: Arc::new(definition_inputs),
        import_routes: Arc::new(import_routes) })
}

pub(super) fn remember(caches: &mut Caches, definitions: Completed, standard: bool) {
    let state=caches.library.as_mut().unwrap();
    state.completed=Some((state.generation,definitions));
    state.standard = standard;
}

pub(super) fn finish_declaration_only(caches: &mut Caches, rust_debug: bool) -> bool {
    let Some(state) = &mut caches.library else { return false; };
    let Some((generation, definitions)) = &state.completed else { return false; };
    if *generation != state.generation || !definitions.functions.is_empty() || definitions.types.is_none() {
        return false;
    }
    state.snapshot = Some(Snapshot {
        generation: state.generation,
        rust_debug,
        source: state.source.clone(),
        functions: definitions.functions.clone(),
        types: definitions.types.clone(),
        objects: Vec::new(),
        extern_symbols: BTreeMap::new(),
        checked: Vec::new(),
        generated: Vec::new(),
    });
    state.current(std::iter::empty());
    true
}

pub(super) fn finish(req: &Request, p: &check::collect::Program, front: &Front, caches: &mut Caches,
    functions:Arc<Vec<Function>>, names:&cgen::names::Names, generated:&[usize],
    llvm_bodies: &BTreeSet<def::LocalDefId>) -> Response {
    let state=caches.library.as_mut().unwrap();
    let rust_debug = req.library_options.debug.native_rust();
    let optimization = req.session.library.as_ref().map_or(crate::protocol::OptLevel::None, |key| key.optimization);
    state.current(functions.iter().map(Function::definition));
    // Generated C may already be current when a later TinyCC operation fails.
    // Invalidate old definition-to-object joins before any fallible emission;
    // content-addressed immutable objects remain available for exact reuse.
    for &n in generated {
        let id=p.disk_id(def::LocalDefId(n as u32));
        state.generated.push(id);
        state.next_code+=1; state.code_generation.insert(id,state.next_code);
        state.by_definition.remove(&id);
    }
    let mut disk_at=vec![None;caches.out.len()];
    for (n,&slot) in front.fn_slot.iter().enumerate() { disk_at[slot as usize]=Some(p.disk_id(def::LocalDefId(n as u32))); }
    let generated_set:BTreeSet<_>=generated.iter().copied().collect();
    let result=(|| -> Result<Snapshot,String> {
        if req.debug || req.cc || req.emit_c.is_some() || req.harness || req.run_args.is_some() {
            return Err("retained library output context changed".into());
        }
        let mut extern_symbols = BTreeMap::new();
        for call in functions.iter().flat_map(|function| function.calls()) {
            if let Some((&krate, _)) = p.imported_crates.iter().find(|(_, stable)| **stable == call.krate) {
                let id = def::DefId { krate, hash: call.hash };
                let (_, _, linkage) = p.native_fn(id).ok_or("completed external call has no checked linkage")?;
                if &linkage.id != call { return Err("external linkage identity changed after checking".into()); }
                extern_symbols.insert(*call, linkage.symbol.clone());
            }
        }
        let mut objects=Vec::new();
        for f in functions.iter() {
            let uses_llvm = rust_debug || llvm_bodies.contains(&f.local());
            let compiled_with_clang = uses_llvm || optimization != crate::protocol::OptLevel::None;
            let slot=front.fn_slot[f.local().0 as usize] as usize;
            let output=&caches.out[slot];
            if !caches.has_out[slot] { return Err("native library function has no current generated body".into()); }
            let uses:Option<BTreeSet<_>>=output.used.iter().map(|&slot|disk_at.get(slot as usize).copied().flatten()).collect();
            // Imported direct calls have no local codegen slot. Their exact
            // linkage is reconciled against the emitted ELF relocations.
            let mut expected:BTreeSet<_>=f.calls().iter().filter(|id| !extern_symbols.contains_key(id)).copied().collect();
            expected.insert(f.definition());
            if uses.as_ref()!=Some(&expected) { return Err("native library generated source graph differs from completed calls".into()); }
            let symbol=format!("f_{}",names.fns[slot].as_ref().ok_or("native library stable symbol missing")?);
            let unchanged=!generated_set.contains(&(f.local().0 as usize));
            let code_generation=*state.code_generation.get(&f.definition()).ok_or("missing current native C generation")?;
            if unchanged && let Some((bound_generation,object))=state.by_definition.get(&f.definition()) {
                if *bound_generation!=code_generation || object.symbol!=symbol || object.uses_llvm!=uses_llvm {
                    return Err("retained native object symbol or ABI context changed".into());
                }
                state.reused_objects+=1; objects.push((object.clone(),true));continue;
            }
            let unwind_tables = !req.session.profile.panic_abort;
            let text=if uses_llvm {
                cgen::native_scalar_llvm_unit(&caches.out, slot, &req.session.target_triple, rust_debug)
            } else {
                cgen::native_scalar_unit(output, unwind_tables)
            }
                .ok_or("native library function requires unrepresented runtime/glue")?;
            if let Some(object)=state.objects.get(&text) {
                if object.definition!=f.definition() || object.symbol!=symbol { return Err("native object cache owner differs".into()); }
                state.by_definition.insert(f.definition(),(code_generation,object.clone()));
                state.reused_objects+=1; objects.push((object.clone(),true));continue;
            }
            state.next_object+=1;
            std::fs::create_dir_all(&caches.obj_dir).map_err(|e|format!("native object staging: {e}"))?;
            let path=caches.obj_dir.join(format!("native-library-{}.o",state.next_object));
            // A fresh path preserves previous object generations on failure.
            if compiled_with_clang {
                crate::cc::compile_scalar_cargo_object(&path, &text, uses_llvm, unwind_tables, optimization)?;
            } else {
                crate::tcc::compile_scalar_object(&path, &text, unwind_tables)?;
            }
            let bytes=std::fs::read(&path).map_err(|e|format!("native object bytes: {e}"))?;
            std::fs::remove_file(&path).map_err(|e|format!("native object staging cleanup: {e}"))?;
            let object=Arc::new(Object {definition:f.definition(),symbol,source_text:Arc::from(text.as_str()),uses_llvm,compiled_with_clang,bytes:Arc::new(bytes),serial:state.next_object});
            state.objects.insert(text,object.clone()); state.by_definition.insert(f.definition(),(code_generation,object.clone()));
            state.compiled_objects+=1; objects.push((object,false));
        }
        let types = state.completed.as_ref()
            .filter(|(generation, _)| *generation == state.generation)
            .and_then(|(_, definitions)| definitions.types.clone());
        Ok(Snapshot { generation:state.generation,rust_debug,source:state.source.clone(),functions,types,
            objects,extern_symbols,checked:state.checked.clone(),generated:generated.iter().map(|&n|p.disk_id(def::LocalDefId(n as u32))).collect() })
    })();
    match result { Ok(snapshot)=>{state.snapshot=Some(snapshot);prune(front,caches);Response::default()},
        Err(error)=>Response{code:3,stderr:format!("native library emission failed: {error}\n"),..Default::default()} }
}
