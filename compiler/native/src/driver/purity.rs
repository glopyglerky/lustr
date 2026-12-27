//! An opt-in proof over the checked, borrow-checked IR. The only effects
//! admitted by this contract are local scalar operations and calls whose
//! callees have the same contract. Every normal path must terminate.
//! Acyclicity is a sufficient termination argument. Loops need a different
//! witness, even if their concrete execution would terminate.
use crate::{
    ast::{BinOp, UnOp},
    check::collect::Program,
    def::{DiskDefId, LocalDefId},
    ir::{Body, CallTarget, Const, Operand, Place, Rvalue, StmtKind, Terminator},
    ty::{TyIntern, TyKind},
};
use std::collections::{BTreeMap, BTreeSet};

struct BodyProof {
    calls: BTreeSet<DiskDefId>,
    blocks: usize,
}

struct Fact {
    head: u64,
    body: u64,
    result: Result<BodyProof, &'static str>,
}

#[derive(Default)]
pub(crate) struct Checked {
    facts: BTreeMap<DiskDefId, Fact>,
    pub(crate) certificate: Option<Certificate>,
}

// Only close() constructs this witness. It is consumed by the Cargo owner
// before it may certify this generation's exact output bytes.
pub(crate) struct Certificate {
    pub(crate) functions: usize,
    pub(crate) blocks: usize,
    pub(crate) checked: usize,
}

fn local(p: &Place) -> bool {
    p.proj.is_empty()
}

fn operand(o: &Operand) -> bool {
    match o {
        Operand::Copy(p) | Operand::Move(p) => local(p),
        Operand::Const(Const::Unit | Const::Bool(_) | Const::Char(_) | Const::Int(..)) => true,
        _ => false,
    }
}

fn total(r: &Rvalue) -> bool {
    match r {
        Rvalue::Use(o) | Rvalue::Un(UnOp::Not, o) => operand(o),
        Rvalue::Bin(op, x, y) => {
            (op.is_cmp() || matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::And | BinOp::Or))
                && operand(x) && operand(y)
        }
        _ => false,
    }
}

// A topological elimination is a constructive ranking proof. A nonempty
// residual graph has a cycle. Do not recurse on the compiler's process stack.
fn ranked(edges: &[Vec<usize>]) -> bool {
    let mut incoming = vec![0usize; edges.len()];
    for &i in edges.iter().flatten() {
        let Some(n) = incoming.get_mut(i) else { return false };
        *n += 1;
    }
    let mut ready: Vec<_> = (0..edges.len()).filter(|&i| incoming[i] == 0).collect();
    let mut ranks = vec![0usize; edges.len()];
    let mut remaining = edges.len();
    while let Some(i) = ready.pop() {
        remaining -= 1;
        ranks[i] = remaining;
        for &dst in &edges[i] {
            incoming[dst] -= 1;
            if incoming[dst] == 0 { ready.push(dst); }
        }
    }
    remaining == 0 && super::ranking::validates(edges, &ranks)
}

fn scalar(o: &Operand) -> Option<u32> {
    match o {
        Operand::Copy(p) | Operand::Move(p) if local(p) => Some(p.local),
        _ => None,
    }
}

// Under the hypothesis that the parameter equals zero, this comparison
// determines exactly one edge. Take both edges for every other condition.
fn when_zero(block: &crate::ir::BlockData, divisor: u32) -> Option<usize> {
    let Terminator::If(test, yes, no) = &block.term else { return None };
    let test = scalar(test)?;
    for stmt in block.stmts.iter().rev() {
        match &stmt.kind {
            StmtKind::Assign(place, value) if place.local == test => {
                let Rvalue::Bin(op, a, b) = value else { return None };
                let zero = |o: &Operand| matches!(o, Operand::Const(Const::Int(0, _)));
                if !(scalar(a) == Some(divisor) && zero(b) || zero(a) && scalar(b) == Some(divisor)) {
                    return None;
                }
                return match op {
                    BinOp::Eq => Some(yes.0 as usize),
                    BinOp::Ne => Some(no.0 as usize),
                    _ => None,
                };
            }
            StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == test => return None,
            _ => {}
        }
    }
    None
}

fn prove_nonzero(body: &Body<'_>, graph: &[Vec<usize>], divisor: u32, sites: &[usize]) -> bool {
    // A parameter cannot change through an alias in scalar IR. Refuse
    // any direct write, even on a path that might be infeasible.
    if divisor == 0 || divisor as usize > body.arg_count {
        return false;
    }
    let Some(decl) = body.locals.get(divisor as usize) else { return false };
    // Signed MIN / -1 and MIN % -1 also panic, so nonzero is insufficient.
    if !matches!(body.tys.kind(decl.ty), TyKind::Int(t) if !t.signed()) {
        return false;
    }
    let mut edges = Vec::new();
    let mut successors = Vec::with_capacity(graph.len());
    for (i, block) in body.blocks.iter().enumerate() {
        if matches!(&block.term, Terminator::Call { dest, .. } if dest.local == divisor)
            || block.stmts.iter().any(|s| matches!(&s.kind, StmtKind::Assign(p, _) if p.local == divisor))
        {
            return false;
        }
        let at = edges.len();
        let selected = when_zero(block, divisor);
        for &to in &graph[i] {
            if selected.is_none_or(|target| to == target) {
                edges.push((i, to));
            }
        }
        successors.push(at..edges.len());
    }
    let mut possible = vec![false; graph.len()];
    let mut pending = vec![0usize];
    while let Some(i) = pending.pop() {
        if possible[i] { continue; }
        possible[i] = true;
        pending.extend(edges[successors[i].clone()].iter().map(|&(_, to)| to));
    }
    super::nonzero::separates(&edges, &possible, sites)
}

fn prove(program: &Program, body: &Body<'_>) -> Result<BodyProof, &'static str> {
    if body.locals.iter().any(|l| !matches!(body.tys.kind(l.ty), TyKind::Unit | TyKind::Bool | TyKind::Char | TyKind::Int(_))) {
        return Err("a local requires a non-scalar ownership or drop proof");
    }
    if body.blocks.is_empty() { return Err("missing control flow"); }
    let mut edges = vec![Vec::new(); body.blocks.len()];
    let mut calls = BTreeSet::new();
    let mut divisors = BTreeMap::<u32, Vec<usize>>::new();
    // Start at the actual entry. Lowering also emits disconnected
    // cleanup blocks ending in Unreachable, even after scalar operations.
    // A normal edge into such a block is always rejected. An unwind edge
    // is excluded only for operations proved total below.
    let mut pending = vec![0usize];
    let mut visited = vec![false; body.blocks.len()];
    let mut blocks = 0;
    while let Some(i) = pending.pop() {
        let block = body.blocks.get(i).ok_or("invalid control-flow target")?;
        if visited[i] { continue; }
        visited[i] = true;
        blocks += 1;
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Assign(place, value) if local(place) && total(value) => {}
                StmtKind::Assign(place, Rvalue::Bin(BinOp::Div | BinOp::Rem, x, y))
                    if local(place) && operand(x) && operand(y) =>
                {
                    if let Operand::Const(Const::Int(bits, ty)) = y {
                        if *bits == 0 || ty.signed() || (ty.bits() < 128 && *bits >= (1u128 << ty.bits())) {
                            return Err("divisor needs a range proof");
                        }
                    } else {
                        let id = scalar(y).ok_or("divisor has no scalar proof")?;
                        divisors.entry(id).or_default().push(i);
                    }
                }
                // All locals above are primitive and have no destructors.
                StmtKind::Drop(_) | StmtKind::StorageDead(_) | StmtKind::FakeRead(_) => {}
                StmtKind::Print { .. } => return Err("I/O is outside the pure contract"),
                _ => return Err("unproved operation or possible arithmetic panic"),
            }
        }
        let next = &mut edges[i];
        match &block.term {
            Terminator::Return => {}
            Terminator::Goto(to) => next.push(to.0 as usize),
            Terminator::If(test, a, b) if operand(test) => {
                next.extend([a.0 as usize, b.0 as usize]);
            }
            Terminator::Call { target, args, dest, next: to, .. } if local(dest) && args.iter().all(operand) => {
                // A call cannot unwind after its totality obligation is
                // discharged. No other exceptional transfer is admissible.
                match *target {
                    CallTarget::Fn(f) => { calls.insert(program.disk_id(f)); }
                    CallTarget::NativeFn(def) => {
                        let (_, _, link) = program.native_fn(def).ok_or("missing linked contract")?;
                        if program.imported_crates.get(&def.krate) != Some(&link.id.krate) {
                            return Err("callee does not belong to the verified imports");
                        }
                    }
                    CallTarget::Builtin(b) if super::library::total_integer_method(b).is_some() => {}
                    _ => return Err("unproved function effect"),
                }
                next.push(to.0 as usize);
            }
            Terminator::Panic(_) => return Err("panic is outside the pure contract"),
            _ => return Err("unproved control flow"),
        }
        pending.extend(next.iter().copied());
    }
    if !ranked(&edges) { return Err("control flow requires a termination proof"); }
    for (divisor, sites) in divisors {
        if !prove_nonzero(body, &edges, divisor, &sites) {
            return Err("division or remainder needs a nonzero and overflow proof on every path");
        }
    }
    Ok(BodyProof { calls, blocks })
}

impl Checked {
    pub(super) fn record(&mut self, p: &Program, id: LocalDefId, head: u64, body: u64, ir: Option<&Body<'_>>) {
        let result = ir.ok_or("missing checked IR").and_then(|ir| prove(p, ir));
        self.facts.insert(p.disk_id(id), Fact { head, body, result });
    }

    pub(super) fn close(&mut self, p: &Program, front: &super::session::Front, count: usize, checked: usize) -> Result<(), String> {
        if p.fns.len() != count || count == 0 || !p.consts.is_empty() || !p.statics.is_empty() || !p.body_consts.is_empty() {
            return Err("generated instances, global items or missing function bodies".into());
        }
        let mut ids = BTreeMap::new();
        for i in 0..count {
            let id = LocalDefId(i as u32);
            if !super::library::source_function(p, id) || ids.insert(p.disk_id(id), i).is_some() {
                return Err("unproved or duplicate function identity".into());
            }
        }
        self.facts.retain(|id, _| ids.contains_key(id));
        let mut graph = vec![Vec::new(); count];
        let mut blocks = 0;
        for (&id, &i) in &ids {
            let slot = front.fn_slot[i] as usize;
            let fact = self.facts.get(&id).filter(|fact| fact.head == front.slot_head[slot] && fact.body == front.slot_hash[slot])
                .ok_or("no proof for the current checked body")?;
            let proof = fact.result.as_ref().map_err(|reason| format!("{}: {reason}", p.name(p.fns[i].name)))?;
            blocks += proof.blocks;
            for call in &proof.calls {
                graph[i].push(*ids.get(call).ok_or("missing local callee proof")?);
            }
        }
        if !ranked(&graph) { return Err("recursive call graph requires a termination proof".into()); }
        self.certificate = Some(Certificate { functions: count, blocks, checked });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ranking_requires_a_well_formed_dag() {
        assert!(super::ranked(&[vec![1, 2], vec![2], vec![]]));
        assert!(!super::ranked(&[vec![1], vec![0]]));
        assert!(!super::ranked(&[vec![], vec![1]]));
        assert!(!super::ranked(&[vec![1]]));
    }
}
