//! Validate a proposed over-approximation of reachable blocks for one
//! input condition. Each checked set contains the entry, is closed under
//! the selected successors and excludes every listed failure site.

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

pub(super) fn target(yes: usize, no: usize, zero: bool, true_when_zero: bool) -> usize
// proof: target
{
    if zero == true_when_zero { yes } else { no }
}

pub(super) fn covers(
    zero_edges: &[(usize, usize)], zero_seen: &[bool],
    other_edges: &[(usize, usize)], other_seen: &[bool],
    sites: &[usize],
) -> bool
// proof: covers
{
    zero_seen.len() == other_seen.len()
        && separates(zero_edges, zero_seen, sites)
        && separates(other_edges, other_seen, sites)
}

// Compare the exact divisor hypothesis (-1 or 0) with zero. Reversed
// places the constant on the left. Inclusive admits equality.
pub(super) fn ordered_zero(negative: bool, reversed: bool, less: bool, inclusive: bool) -> bool
// proof: ordered_zero
{
    if negative { less != reversed } else { inclusive }
}
