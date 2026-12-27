//! Check an untrusted proposed ranking of a finite graph. Every edge
//! must strictly decrease a natural number. The Verus harness inserts
//! specifications at the markers without replacing any executable code.

pub(super) fn validates(edges: &[Vec<usize>], ranks: &[usize]) -> bool
// proof: validates
{
    if ranks.len() != edges.len() {
        return false;
    }
    let mut i = 0;
    while i < edges.len()
    // proof: vertices
    {
        let outgoing = &edges[i];
        let mut j = 0;
        while j < outgoing.len()
        // proof: outgoing
        {
            let to = outgoing[j];
            if to >= ranks.len() || ranks[i] <= ranks[to] {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}
