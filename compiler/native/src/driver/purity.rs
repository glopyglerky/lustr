//! An opt-in proof over the checked, borrow-checked IR. The only effects
//! admitted by this contract are local scalar operations and calls whose
//! callees have the same contract. Every normal path must terminate.
//! Rank the normal graph after certifying guarded counter loops. The call
//! graph must still be acyclic.
use crate::{
    ast::{BinOp, UnOp},
    check::collect::Program,
    def::{DiskDefId, LocalDefId},
    ir::{Body, CallTarget, Const, Operand, Place, Rvalue, StmtKind, Terminator},
    ty::{IntTy, TyIntern, TyKind},
};
use std::collections::{BTreeMap, BTreeSet};

// Only this module can construct the capability used by metadata and
// instruction selection. It is neither serialized nor read from an audit log.
pub(crate) struct Totality(());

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
    /// Fully moved inputs of each checked generic definition. Each
    /// transfer is a single normalized block, with no calls or live drops.
    pub(crate) transfers: Vec<(String, usize, Option<usize>, Vec<u32>)>,
    pub(crate) scalar_inputs: (usize, usize),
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

// Zero and Other partition an unchanged input (false and true for a
// boolean). MinusOne is a separate, exact signed overflow hypothesis.
// An unknown comparison must retain both successors.
#[derive(Clone, Copy, PartialEq)]
enum Input { Zero, Other, MinusOne }

fn under_guard(
    block: &crate::ir::BlockData, parameter: u32, input: Input, incoming: Option<(u32, bool)>,
) -> Option<usize> {
    let Terminator::If(test, yes, no) = &block.term else { return None };
    let zero = input == Input::Zero;
    let branch = |when_zero| Some(super::nonzero::target(yes.0 as usize, no.0 as usize, zero, when_zero));
    let mut test = scalar(test)?;
    if test == parameter { return branch(false); }
    for stmt in block.stmts.iter().rev() {
        match &stmt.kind {
            StmtKind::Assign(place, value) if place.local == test => {
                match value {
                    Rvalue::Use(o) => {
                        test = scalar(o)?;
                        if test == parameter { return branch(false); }
                    }
                    Rvalue::Un(UnOp::Not, o) if scalar(o) == Some(parameter) => return branch(true),
                    Rvalue::Bin(op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge), a, b)
                        if input != Input::Other =>
                    {
                        let reversed = if scalar(a) == Some(parameter) && matches!(b, Operand::Const(Const::Int(0, _))) {
                            false
                        } else if scalar(b) == Some(parameter) && matches!(a, Operand::Const(Const::Int(0, _))) {
                            true
                        } else {
                            return None;
                        };
                        let take = super::nonzero::ordered_zero(input == Input::MinusOne, reversed,
                            matches!(op, BinOp::Lt | BinOp::Le), matches!(op, BinOp::Le | BinOp::Ge));
                        return Some(if take { yes.0 as usize } else { no.0 as usize });
                    }
                    Rvalue::Bin(op @ (BinOp::Eq | BinOp::Ne), a, b) => {
                        let constant = if scalar(a) == Some(parameter) { b }
                            else if scalar(b) == Some(parameter) { a }
                            else { return None };
                        let equals_zero = match constant {
                            Operand::Const(Const::Int(0, _) | Const::Bool(false)) => true,
                            Operand::Const(Const::Bool(true)) => false,
                            _ => return None,
                        };
                        return branch(matches!(op, BinOp::Eq) == equals_zero);
                    }
                    _ => return None,
                }
            }
            StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == test => return None,
            _ => {}
        }
    }
    let (id, value) = incoming?;
    if id != test { return None; }
    Some(if value { yes.0 as usize } else { no.0 as usize })
}

// References and projections are rejected before this pass. Calls and
// assignments are the remaining ways to replace an input's value.
fn stable(body: &Body<'_>, parameter: u32) -> bool {
    parameter > 0 && (parameter as usize) <= body.arg_count && body.blocks.iter().all(|block| {
        !matches!(&block.term, Terminator::Call { dest, .. } if dest.local == parameter)
            && !block.stmts.iter().any(|s| matches!(&s.kind, StmtKind::Assign(p, _) if p.local == parameter))
    })
}

struct Cut {
    edges: Vec<(usize, usize)>,
    possible: Vec<bool>,
}

// Track the tested boolean on an incoming edge. This covers the join
// that lowering introduces for && and ||. A second incompatible input
// discards the fact and schedules the block again with both paths open.
fn reach(body: &Body<'_>, graph: &[Vec<usize>], parameter: u32, input: Input) -> Cut {
    reachable(body, graph, |block, fact| under_guard(block, parameter, input, fact))
}

fn reachable(
    body: &Body<'_>, graph: &[Vec<usize>],
    select: impl Fn(&crate::ir::BlockData, Option<(u32, bool)>) -> Option<usize>,
) -> Cut {
    let mut edges = Vec::new();
    let mut incoming = vec![None; graph.len()];
    let mut possible = vec![false; graph.len()];
    possible[0] = true;
    let mut pending = vec![0usize];
    while let Some(i) = pending.pop() {
        let block = &body.blocks[i];
        let selected = select(block, incoming[i]);
        for &to in &graph[i] {
            if selected.is_some_and(|target| to != target) { continue; }
            edges.push((i, to));
            let fact = match &block.term {
                Terminator::If(test, yes, no) if yes.0 != no.0 => scalar(test).map(|id| (id, yes.0 as usize == to)),
                _ => None,
            };
            if !possible[to] {
                possible[to] = true;
                incoming[to] = fact;
                pending.push(to);
            } else if incoming[to].is_some() && incoming[to] != fact {
                incoming[to] = None;
                pending.push(to);
            }
        }
    }
    Cut { edges, possible }
}

fn safe_divisor(body: &Body<'_>, graph: &[Vec<usize>], divisor: u32, sites: &[usize]) -> bool {
    let Some(decl) = body.locals.get(divisor as usize) else { return false };
    let TyKind::Int(ty) = body.tys.kind(decl.ty) else { return false };
    if !stable(body, divisor) { return false; }
    let zero = reach(body, graph, divisor, Input::Zero);
    if !ty.signed() {
        return super::nonzero::separates(&zero.edges, &zero.possible, sites);
    }
    // MIN / -1 and MIN % -1 panic, including without overflow checks.
    // Exclude -1 for every numerator, without assuming anything about it.
    let minus_one = reach(body, graph, divisor, Input::MinusOne);
    super::nonzero::covers(&zero.edges, &zero.possible, &minus_one.edges, &minus_one.possible, sites)
}

fn excludes_panics(body: &Body<'_>, graph: &[Vec<usize>], failures: &[usize]) -> bool {
    if failures.is_empty() { return true; }
    let mut pending = failures.to_vec();
    for id in 1..=body.arg_count {
        let Some(decl) = body.locals.get(id) else { return false };
        let Ok(parameter) = u32::try_from(id) else { return false };
        if !matches!(body.tys.kind(decl.ty), TyKind::Int(_) | TyKind::Bool) || !stable(body, parameter) {
            continue;
        }
        let zero = reach(body, graph, parameter, Input::Zero);
        let other = reach(body, graph, parameter, Input::Other);
        // Independent assertions can have independent witnesses. Both
        // halves for any one site must refer to the SAME parameter.
        let mut covered = Vec::new();
        pending.retain(|&i| {
            if zero.possible[i] || other.possible[i] { return true; }
            covered.push(i);
            false
        });
        if !covered.is_empty()
            && !super::nonzero::covers(&zero.edges, &zero.possible, &other.edges, &other.possible, &covered) {
            return false;
        }
        if pending.is_empty() { return true; }
    }
    false
}

// proof: countdown start
// Return the branch index (true = 0) and a positive lower bound on the
// rank there. Increasing counters rank by max - counter. Reflecting both
// operands reverses order, so exchange their positions in the comparison.
fn countdown_bound(op: &BinOp, reversed: bool, bound: u128, max: u128, increasing: bool) -> Option<(usize, u128)>
// proof: countdown_bound
{
    if bound > max { return None; }
    let bound = if increasing { max - bound } else { bound };
    let reversed = reversed != increasing;
    let (less, inclusive) = match op {
        BinOp::Eq => return if bound == 0 { Some((1, 1)) } else { Some((0, bound)) },
        BinOp::Ne => return if bound == 0 { Some((0, 1)) } else { Some((1, bound)) },
        BinOp::Lt => (true, false),
        BinOp::Le => (true, true),
        BinOp::Gt => (false, false),
        BinOp::Ge => (false, true),
        _ => return None,
    };
    // Negating the comparison also exchanges strict and inclusive.
    let lower_on_true = less == reversed;
    let edge = if lower_on_true { 0 } else { 1 };
    if lower_on_true != inclusive {
        if bound == max { return None; }
        Some((edge, bound + 1))
    } else if bound > 0 {
        Some((edge, bound))
    } else {
        None
    }
}

// A Keep preserves the counter, but may replace any temporary. A Step
// writes counter +/- step to its destination (true for addition). A Copy
// writes a local to the counter. Other counter writes and kills fail
// during extraction.
enum Change {
    Keep,
    Step(u32, u128, bool),
    Copy(u32),
}

fn descends(changes: &[Change], counter: u32, minimum: u128, increasing: bool) -> bool
// proof: descends
{
    let mut first = 0;
    while first < changes.len()
    // proof: prefix
    {
        if !matches!(changes[first], Change::Keep) {
            break;
        }
        first += 1;
    }
    if first == changes.len() {
        return false;
    }
    let (destination, step) = match changes[first] {
        Change::Step(dst, step, add) if add == increasing => (dst, step),
        _ => return false,
    };
    if step == 0 || step > minimum {
        return false;
    }
    let mut i = first + 1;
    if destination != counter {
        if i == changes.len() {
            return false;
        }
        match changes[i] {
            Change::Copy(src) if src == destination => {}
            _ => return false,
        }
        i += 1;
    }
    while i < changes.len()
    // proof: suffix
    {
        if !matches!(changes[i], Change::Keep) {
            return false;
        }
        i += 1;
    }
    // proof: witness
    true
}

// A segment runs between forks and joins. It must preserve the
// counter, or consume the iteration's single guaranteed rank decrease.
fn advance_segment(
    changes: &[Change], counter: u32, minimum: u128, increasing: bool, decreased: bool,
) -> Option<bool>
// proof: advance_segment
{
    let mut j = 0;
    while j < changes.len()
    // proof: segment_prefix
    {
        if !matches!(changes[j], Change::Keep) {
            if decreased || !descends(changes, counter, minimum, increasing) {
                return None;
            }
            return Some(true);
        }
        j += 1;
    }
    Some(decreased)
}

// Return the only branch that can be taken with insufficient funds.
// On the opposite branch, subtracting the charge leaves a representable
// balance and exactly conserves the two unsigned quantities.
fn insufficient_edge(op: &BinOp, reversed: bool) -> Option<usize>
// proof: insufficient_edge
{
    let when_short = match op {
        BinOp::Lt | BinOp::Le => !reversed,
        BinOp::Gt | BinOp::Ge => reversed,
        BinOp::Eq => false,
        BinOp::Ne => true,
        _ => return None,
    };
    Some(if when_short { 0 } else { 1 })
}
// proof: countdown end

// Check all subtractions of the same pair with one reachability pass.
// Only prune an edge when the branch reads a fresh comparison of these
// exact, immutable arguments. In particular, a comparison after a debit
// cannot justify that debit, nor can a comparison of a different charge.
fn safe_debits(
    body: &Body<'_>, graph: &[Vec<usize>], balance: u32, charge: u32, sites: &[usize],
) -> bool {
    let Some(left) = body.locals.get(balance as usize) else { return false };
    let Some(right) = body.locals.get(charge as usize) else { return false };
    if left.ty != right.ty || !matches!(body.tys.kind(left.ty), TyKind::Int(ty) if !ty.signed())
        || !stable(body, balance) || !stable(body, charge)
    {
        return false;
    }
    let cut = reachable(body, graph, |block, _| {
        let Terminator::If(test, yes, no) = &block.term else { return None };
        let mut test = scalar(test)?;
        for stmt in block.stmts.iter().rev() {
            match &stmt.kind {
                StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == test => return None,
                StmtKind::Assign(place, value) if place.local == test => {
                    // Short-circuit lowering can copy the comparison into
                    // the result temporary before branching. Follow only
                    // scalar copies at this program point in this block.
                    if let Rvalue::Use(source) = value {
                        test = scalar(source)?;
                        continue;
                    }
                    let Rvalue::Bin(op, a, b) = value else { return None };
                    let pair = (scalar(a)?, scalar(b)?);
                    if pair != (balance, charge) && pair != (charge, balance) { return None; }
                    let edge = insufficient_edge(op, pair == (charge, balance))?;
                    return Some(if edge == 0 { yes.0 as usize } else { no.0 as usize });
                }
                _ => {}
            }
        }
        None
    });
    super::nonzero::separates(&cut.edges, &cut.possible, sites)
}

// Under the hypothesis that a + b overflows, a comparison of b with
// capacity - a must take the insufficient edge. Every subtraction is a
// separate obligation checked by safe_debits. Walk only the current
// block's reaching definitions, never a similarly named temporary or an
// assignment after the comparison.
fn safe_sum(body: &Body<'_>, graph: &[Vec<usize>], a: u32, b: u32, sites: &[usize]) -> bool {
    let Some(left) = body.locals.get(a as usize) else { return false };
    let Some(right) = body.locals.get(b as usize) else { return false };
    if left.ty != right.ty || !matches!(body.tys.kind(left.ty), TyKind::Int(ty) if !ty.signed())
        || !stable(body, a) || !stable(body, b) {
        return false;
    }
    let cut = reachable(body, graph, |block, _| {
        let Terminator::If(test, yes, no) = &block.term else { return None };
        let mut target = scalar(test)?;
        let mut comparison = None;
        for stmt in block.stmts.iter().rev() {
            match &stmt.kind {
                StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == target => return None,
                StmtKind::Assign(place, value) if place.local == target && local(place) => {
                    if let Rvalue::Use(src) = value {
                        target = scalar(src)?;
                        continue;
                    }
                    let Rvalue::Bin(op, x, y) = value else { return None };
                    let (x, y) = (scalar(x)?, scalar(y)?);
                    if let Some((edge, used)) = comparison {
                        if !matches!(op, BinOp::Sub) || y != used || !stable(body, x)
                            || body.locals.get(x as usize)?.ty != left.ty {
                            return None;
                        }
                        return Some(if edge == 0 { yes.0 as usize } else { no.0 as usize });
                    }
                    // Locate the exact summand compared to the headroom.
                    let reversed = x == a || x == b;
                    let charge = if reversed { x } else { y };
                    if charge != a && charge != b { return None; }
                    let used = if charge == a { b } else { a };
                    comparison = Some((insufficient_edge(op, reversed)?, used));
                    target = if reversed { y } else { x };
                }
                _ => {}
            }
        }
        None
    });
    super::nonzero::separates(&cut.edges, &cut.possible, sites)
}

struct Guard {
    counter: u32,
    ty: IntTy,
    increasing: bool,
    edge: usize,
    minimum: u128,
}

fn unsigned_literal(o: &Operand, ty: IntTy) -> Option<u128> {
    match o {
        Operand::Const(Const::Int(bits, actual))
            if *actual == ty && !ty.signed() && *bits <= ty.max128() => Some(*bits),
        _ => None,
    }
}

// Only use a direct comparison in the header. Neither a stale boolean
// from another block nor a counter replaced after the test can guard a
// step. Reject bounds outside the counter's actual width.
fn countdown_guard(body: &Body<'_>, header: &crate::ir::BlockData, increasing: bool) -> Option<Guard> {
    let Terminator::If(test, ..) = &header.term else { return None };
    let test = scalar(test)?;
    for stmt in header.stmts.iter().rev() {
        match &stmt.kind {
            StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == test => return None,
            StmtKind::Assign(place, value) if place.local == test => {
                let Rvalue::Bin(op, a, b) = value else { return None };
                let (counter, literal, reversed) = match (scalar(a), scalar(b)) {
                    (Some(id), None) => (id, b, false),
                    (None, Some(id)) => (id, a, true),
                    _ => return None,
                };
                let decl = body.locals.get(counter as usize)?;
                let TyKind::Int(ty) = body.tys.kind(decl.ty) else { return None };
                let bound = unsigned_literal(literal, ty)?;
                let (edge, minimum) = countdown_bound(op, reversed, bound, ty.max128(), increasing)?;
                if header.stmts.iter().any(|s| match &s.kind {
                    StmtKind::Assign(p, _) => p.local == counter,
                    StmtKind::StorageDead(id) | StmtKind::Drop(id) => *id == counter,
                    _ => false,
                }) {
                    return None;
                }
                return Some(Guard { counter, ty, increasing, edge, minimum });
            }
            _ => {}
        }
    }
    None
}

// A loop body may branch, join and continue. Start with the guarded
// edge and schedule each segment only after every incoming edge has
// supplied the same progress fact. A bypass or an interior cycle leaves
// at least one join waiting. No enumeration of branch combinations.
fn countdown(
    body: &Body<'_>, graph: &[Vec<usize>], incoming: &[usize], head: usize, guard: &Guard,
) -> Option<Vec<usize>> {
    let entry = graph[head][guard.edge];
    if entry == head || entry == 0 || incoming[entry] != 1 { return None; }
    let mut ready = vec![(entry, false)];
    let mut joins = BTreeMap::new();
    let mut covered = Vec::new();
    let mut returned = false;
    while let Some((mut i, decreased)) = ready.pop() {
        let start = covered.len();
        loop {
            if covered.len() >= graph.len() || graph[i].is_empty() { return None; }
            covered.push(i);
            let [next] = graph[i].as_slice() else { break };
            if *next == head || incoming[*next] != 1 { break; }
            if *next == 0 { return None; }
            i = *next;
        }
        let changes = segment_changes(body, &covered[start..], guard)?;
        let after = advance_segment(&changes, guard.counter, guard.minimum, guard.increasing, decreased)?;
        for &next in &graph[i] {
            if next == head {
                if !after { return None; }
                returned = true;
                continue;
            }
            if next == 0 { return None; }
            let (seen, progress) = joins.entry(next).or_insert((0usize, after));
            if *progress != after { return None; }
            *seen += 1;
            if *seen == incoming[next] {
                joins.remove(&next);
                ready.push((next, after));
            }
        }
    }
    (returned && joins.is_empty()).then_some(covered)
}

fn segment_changes(body: &Body<'_>, path: &[usize], guard: &Guard) -> Option<Vec<Change>> {
    use crate::check::Builtin::{WrappingAdd, WrappingSub};
    let counter = guard.counter;
    // Look backwards to distinguish a wrapping update via a temporary
    // from a total wrapping calculation unrelated to the counter write.
    // Checked arithmetic is always an obligation, even for unused results.
    let mut changes = Vec::new();
    for &i in path.iter().rev() {
        let block = &body.blocks[i];
        if let Terminator::Call { target, args, dest, .. } = &block.term {
            let feeds_counter = dest.local == counter
                || matches!(changes.last(), Some(Change::Copy(src)) if *src == dest.local);
            changes.push(match (target, args.as_slice()) {
                _ if !feeds_counter => Change::Keep,
                (CallTarget::Builtin(op @ (WrappingAdd | WrappingSub)), [x, y])
                    if scalar(x) == Some(counter) =>
                    Change::Step(dest.local, unsigned_literal(y, guard.ty)?, matches!(op, WrappingAdd)),
                _ => return None,
            });
        }
        for stmt in block.stmts.iter().rev() {
            changes.push(match &stmt.kind {
                StmtKind::Assign(p, Rvalue::Bin(op @ (BinOp::Add | BinOp::Sub), x, y)) => {
                    if scalar(x) != Some(counter) { return None; }
                    Change::Step(p.local, unsigned_literal(y, guard.ty)?, matches!(op, BinOp::Add))
                }
                StmtKind::Assign(p, Rvalue::Use(o)) if p.local == counter => Change::Copy(scalar(o)?),
                StmtKind::Assign(p, _) if p.local == counter => return None,
                StmtKind::StorageDead(id) | StmtKind::Drop(id) if *id == counter => return None,
                _ => Change::Keep,
            });
        }
    }
    changes.reverse();
    Some(changes)
}

// A certified edge returns to the header with a strictly smaller unsigned
// rank, so only finitely many consecutive traversals are
// possible. Contract those traversals for ranking only. Assertions, calls
// and divisor checks still see the original graph, including all loop edges.
fn terminates(body: &Body<'_>, graph: &[Vec<usize>], mut arithmetic: BTreeSet<usize>) -> bool {
    if ranked(graph) { return arithmetic.is_empty(); }
    let mut incoming = vec![0usize; graph.len()];
    for &i in graph.iter().flatten() {
        incoming[i] += 1;
    }
    let mut residual = graph.to_vec();
    for (head, edges) in graph.iter().enumerate() {
        // A non-entry header needs both an entry edge and a back edge.
        if edges.len() != 2 || (head != 0 && incoming[head] < 2) { continue; }
        for increasing in [false, true] {
            let Some(guard) = countdown_guard(body, &body.blocks[head], increasing) else { continue };
            let Some(path) = countdown(body, graph, &incoming, head, &guard) else { continue };
            residual[head].remove(guard.edge);
            for i in path {
                arithmetic.remove(&i);
            }
            // One rank per header. Contracting opposite arms independently
            // could certify an infinite alternation between two values.
            break;
        }
    }
    arithmetic.is_empty() && ranked(&residual)
}

fn prove(program: &Program, body: &Body<'_>) -> Result<BodyProof, &'static str> {
    if body.locals.iter().any(|l| !matches!(body.tys.kind(l.ty), TyKind::Unit | TyKind::Bool | TyKind::Char | TyKind::Int(_))) {
        return Err("a local requires a non-scalar ownership or drop proof");
    }
    if body.blocks.is_empty() { return Err("missing control flow"); }
    let mut edges = vec![Vec::new(); body.blocks.len()];
    let mut calls = BTreeSet::new();
    let mut failures = Vec::new();
    let mut arithmetic = BTreeSet::new();
    let mut sums = BTreeMap::<(u32, u32), Vec<usize>>::new();
    let mut debits = BTreeMap::<(u32, u32), Vec<usize>>::new();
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
                        // Accept only positive values representable by the operand type.
                        let width = ty.bits() - if ty.signed() { 1 } else { 0 };
                        if *bits == 0 || (width < 128 && *bits >= (1u128 << width)) {
                            return Err("divisor needs a range proof");
                        }
                    } else {
                        let id = scalar(y).ok_or("divisor has no scalar proof")?;
                        divisors.entry(id).or_default().push(i);
                    }
                }
                StmtKind::Assign(place, Rvalue::Bin(BinOp::Add, x, y))
                    if local(place) && scalar(x).is_some() && scalar(y).is_some() =>
                {
                    let (x, y) = (scalar(x).unwrap(), scalar(y).unwrap());
                    sums.entry((x.min(y), x.max(y))).or_default().push(i);
                }
                StmtKind::Assign(place, Rvalue::Bin(BinOp::Sub, x, y))
                    if local(place) && scalar(x).is_some() && scalar(y).is_some() =>
                {
                    debits.entry((scalar(x).unwrap(), scalar(y).unwrap())).or_default().push(i);
                }
                StmtKind::Assign(place, Rvalue::Bin(BinOp::Add | BinOp::Sub, x, y))
                    if local(place) && operand(x) && operand(y) =>
                {
                    // Pending until every checked step in this block is
                    // covered by a single-entry countdown witness.
                    arithmetic.insert(i);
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
                    CallTarget::Builtin(crate::check::Builtin::DivCeil)
                        if super::library::ceiling_half(args) => {}
                    CallTarget::Builtin(b) if super::library::total_integer_method(b).is_some() => {}
                    _ => return Err("unproved function effect"),
                }
                next.push(to.0 as usize);
            }
            Terminator::Panic(_) => failures.push(i),
            _ => return Err("unproved control flow"),
        }
        pending.extend(next.iter().copied());
    }
    if !terminates(body, &edges, arithmetic) {
        return Err("control flow requires a termination proof and checked addition or subtraction must be guarded");
    }
    if !excludes_panics(body, &edges, &failures) {
        return Err("an assertion or panic is reachable or lacks a proof");
    }
    for ((balance, charge), sites) in debits {
        if !safe_debits(body, &edges, balance, charge, &sites) {
            return Err("unsigned subtraction needs a sufficient balance on every path");
        }
    }
    for ((a, b), sites) in sums {
        if !safe_sum(body, &edges, a, b, &sites) {
            return Err("checked addition requires sufficient unsigned capacity on every path");
        }
    }
    for (divisor, sites) in divisors {
        if !safe_divisor(body, &edges, divisor, &sites) {
            return Err("division or remainder needs a nonzero and overflow proof on every path");
        }
    }
    Ok(BodyProof { calls, blocks })
}

impl Checked {
    pub(super) fn has_result(&self, f: &super::library::ProviderBody) -> bool {
        self.facts.get(&f.definition).is_some_and(|fact| fact.head == f.head && fact.body == f.body)
    }

    pub(super) fn record(&mut self, p: &Program, id: LocalDefId, head: u64, body: u64, ir: Option<&Body<'_>>) {
        let function = p.fn_def(id);
        let result = if function.qual.is_unsafe || p.ast.exprs[function.exprs.0 as usize..function.exprs.1 as usize]
            .iter().any(|expr| matches!(expr, crate::ast::Expr::UnsafeBlock(_))) {
            Err("unsafe code requires an explicit memory and effect contract")
        } else {
            ir.ok_or("missing checked IR").and_then(|ir| prove(p, ir))
        };
        self.facts.insert(p.disk_id(id), Fact { head, body, result });
    }

    pub(super) fn close(&mut self, p: &Program, declarations: Option<&super::library::Declarations>, checked: usize) -> Result<(), String> {
        let declarations = declarations.ok_or("missing checked declaration inventory")?;
        if let Some(reason) = declarations.unsupported {
            return Err(format!("unproved declaration inventory: {reason}"));
        }
        let mut transfers = Vec::with_capacity(declarations.transfers().len());
        for &id in declarations.transfers() {
            use crate::check::generics::Transfer;
            let f = p.fn_def(id);
            if f.qual.is_unsafe || p.ast.exprs[f.exprs.0 as usize..f.exprs.1 as usize]
                .iter().any(|expr| matches!(expr, crate::ast::Expr::UnsafeBlock(_))) {
                return Err("unsafe generic body requires a memory and effect contract".into());
            }
            // Only a successful rigid-parameter check and borrow check
            // can retain a transfer. It contains no operation on the type
            // itself. Validate its inverse for all possible argument values.
            let t = p.gx.fn_templates[id.0 as usize].as_ref().and_then(|t| t.transfer.as_deref())
                .ok_or("missing checked generic transfer")?;
            let slots = match t {
                Transfer::Argument(i) => std::slice::from_ref(i),
                Transfer::Fields(slots) | Transfer::Record(_, slots) | Transfer::Tuple(slots) | Transfer::Array(slots) => slots.as_slice(),
            };
            let arity = p.fn_info(id).params.len();
            let fields = if matches!(t, Transfer::Fields(_)) {
                let owner = p.fn_info(id).owner.ok_or("missing transferred record")?;
                let adt = p.adt(owner);
                if arity != 1 || adt.is_enum || adt.variants.len() != 1 || p.drop_adts.contains(&owner) {
                    return Err("unproved field transfer".into());
                }
                Some(adt.variants[0].fields.len())
            } else { None };
            if !super::imports::linear_transfer(slots, fields.unwrap_or(arity)) {
                return Err("unbalanced generic transfer".into());
            }
            // Resolve the defining namespace before exporting the witness.
            // Two providers in the same crate may have identical leaf names.
            let leaf = super::library::completion::transfer_leaf(p, f.name);
            let tables = p.resolved.as_ref().ok_or("missing transfer resolution")?;
            let nominal = p.fn_info(id).owner.map(|owner| p.def_of_adt(owner));
            let info = tables.def_info.get(&nominal.unwrap_or_else(|| p.def_id(id))).ok_or("missing transfer definition")?;
            let module = info.module;
            let leaf = if nominal.is_some() {
                let owner = super::library::completion::transfer_leaf(p, info.flat);
                if !owner.starts_with(|c: char| c.is_ascii_uppercase()) {
                    return Err("ambiguous transfer owner".into());
                }
                format!("{owner}::{leaf}")
            } else { leaf.to_owned() };
            let root = crate::ty::defs::ROOT_MODULE;
            let name = if module == root {
                leaf
            } else {
                let owner = &tables.modules[module.0 as usize];
                if owner.parent != Some(root) { return Err("unrepresented transfer namespace".into()); }
                format!("{}::{leaf}", p.interner.get(owner.name))
            };
            transfers.push((name, arity, fields, slots.to_vec()));
        }
        let count = declarations.providers.len();
        if (count == 0 && transfers.is_empty()) || !p.statics.is_empty() || !p.body_consts.is_empty() {
            return Err("storage, body constants or missing function bodies".into());
        }
        let scalar_inputs = super::library::completion::constant_inputs(p)
            .ok_or("unrepresented constant value or origin")?;
        let mut ids = BTreeMap::new();
        for (i, f) in declarations.providers.iter().enumerate() {
            if ids.insert(f.definition, i).is_some() {
                return Err("duplicate function identity".into());
            }
        }
        self.facts.retain(|id, _| ids.contains_key(id));
        let mut graph = vec![Vec::new(); count];
        let mut blocks = 0;
        for (i, f) in declarations.providers.iter().enumerate() {
            let fact = self.facts.get(&f.definition).filter(|fact| fact.head == f.head && fact.body == f.body)
                .ok_or("no proof for the current checked body")?;
            let proof = fact.result.as_ref().map_err(|reason| format!("{}: {reason}", p.name(p.fns[f.local.0 as usize].name)))?;
            blocks += proof.blocks;
            for call in &proof.calls {
                graph[i].push(*ids.get(call).ok_or("missing local callee proof")?);
            }
        }
        if !ranked(&graph) { return Err("recursive call graph requires a termination proof".into()); }
        p.totality.set(Totality(())).map_err(|_| "stale totality proof in retained program")?;
        let functions = count + transfers.len();
        let blocks = blocks + transfers.len();
        self.certificate = Some(Certificate { functions, transfers, scalar_inputs, blocks, checked });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn countdown_requires_exactly_one_guarded_update() {
        use super::Change::*;
        for increasing in [false, true] {
            let valid = |changes: &[super::Change], min| super::descends(changes, 1, min, increasing);
            let step = |dst, n| Step(dst, n, increasing);
            assert!(valid(&[Keep, step(1, 1), Keep], 1));
            assert!(valid(&[step(2, 1), Copy(2)], 1));
            assert!(!valid(&[], 1));
            assert!(!valid(&[Keep], 1));
            assert!(!valid(&[step(2, 1)], 1));
            assert!(!valid(&[step(2, 1), Copy(3)], 1));
            assert!(!valid(&[step(2, 1), Keep, Copy(2)], 1));
            assert!(!valid(&[step(1, 1), Copy(2)], 1));
            assert!(!valid(&[step(1, 1), step(1, 1)], 1));
            assert!(!valid(&[Copy(2), step(1, 1)], 1));
            assert!(valid(&[Keep, step(2, 7), Copy(2), Keep], 8));
            assert!(valid(&[step(1, u128::MAX)], u128::MAX));
            assert!(!valid(&[step(1, 0)], 8));
            assert!(!valid(&[step(2, 9), Copy(2)], 8));
            assert!(!valid(&[Step(1, 1, !increasing)], 8));
        }
    }

    #[test]
    fn branches_preserve_or_consume_one_decrement() {
        use super::{advance_segment, Change::*};
        for prior in [false, true] {
            for inc in [false, true] {
                let advance = |changes: &[super::Change]| advance_segment(changes, 0, 5, inc, prior);
                assert_eq!(advance(&[]), Some(prior));
                assert_eq!(advance(&[Keep, Keep]), Some(prior));
                assert_eq!(advance(&[Step(0, 6, inc)]), None);
                assert_eq!(advance(&[Copy(3)]), None);
                assert_eq!(advance(&[Step(2, 1, inc), Copy(2)]), (!prior).then_some(true));
                assert_eq!(advance(&[Step(2, 1, !inc), Copy(2)]), None);
            }
        }
    }

    #[test]
    fn countdown_bounds_respect_order_width_and_strictness() {
        use super::{countdown_bound, unsigned_literal, BinOp::*, Const, IntTy::*, Operand};
        let down = |op, reversed, bound| countdown_bound(op, reversed, bound, u128::MAX, false);
        assert_eq!(down(&Gt, false, 6), Some((0, 7)));
        assert_eq!(down(&Le, true, 7), Some((0, 7)));
        assert_eq!(down(&Lt, false, 7), Some((1, 7)));
        assert_eq!(down(&Ge, true, 6), Some((1, 7)));
        assert_eq!(down(&Eq, false, 0), Some((1, 1)));
        assert_eq!(down(&Ne, true, 7), Some((1, 7)));
        assert_eq!(down(&Ge, false, 0), None);
        assert_eq!(down(&Gt, false, u128::MAX), None);
        assert_eq!(down(&Le, true, u128::MAX), Some((0, u128::MAX)));
        assert_eq!(down(&Add, false, 7), None);
        let up = |op, reversed, bound| countdown_bound(op, reversed, bound, U8.max128(), true);
        assert_eq!(up(&Lt, false, 250), Some((0, 6)));
        assert_eq!(up(&Ge, true, 249), Some((0, 6)));
        assert_eq!(up(&Le, false, 250), Some((0, 5)));
        assert_eq!(up(&Gt, false, 249), Some((1, 6)));
        assert_eq!(up(&Eq, false, 0), Some((0, 255)));
        assert_eq!(up(&Ne, true, 255), Some((0, 1)));
        assert_eq!(up(&Le, false, 255), None);
        assert_eq!(up(&Lt, false, 0), None);
        assert_eq!(up(&Gt, true, 256), None);
        assert_eq!(countdown_bound(&Lt, false, 1, u128::MAX, true), Some((0, u128::MAX)));
        let literal = |n, ty| Operand::Const(Const::Int(n, ty));
        assert_eq!(unsigned_literal(&literal(255, U8), U8), Some(255));
        assert_eq!(unsigned_literal(&literal(256, U8), U8), None);
        assert_eq!(unsigned_literal(&literal(7, I8), I8), None);
        assert_eq!(unsigned_literal(&literal(7, U16), U8), None);
    }

    #[test]
    fn ranking_requires_a_well_formed_dag() {
        assert!(super::ranked(&[vec![1, 2], vec![2], vec![]]));
        assert!(!super::ranked(&[vec![1], vec![0]]));
        assert!(!super::ranked(&[vec![], vec![1]]));
        assert!(!super::ranked(&[vec![1]]));
    }
}
