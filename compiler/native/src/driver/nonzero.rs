//! Validate a proposed over-approximation of the blocks reachable when a
//! divisor is zero. Every possible path starts at block 0, stays in the
//! set, and avoids every site requiring a nonzero divisor.

pub(super) fn separates(edges: &[(usize, usize)], possible: &[bool], sites: &[usize]) -> bool
// proof: separates
{
    if possible.len() == 0 || !possible[0] {
        return false;
    }
    let mut i = 0;
    while i < edges.len()
    // proof: closure
    {
        let (from, to) = edges[i];
        if from >= possible.len() || to >= possible.len() {
            return false;
        }
        if possible[from] && !possible[to] {
            return false;
        }
        i += 1;
    }
    let mut j = 0;
    while j < sites.len()
    // proof: sites
    {
        let site = sites[j];
        if site >= possible.len() || possible[site] {
            return false;
        }
        j += 1;
    }
    true
}
