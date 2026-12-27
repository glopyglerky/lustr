//! Stream whole, nonempty groups into debug test units in source order.
//! A nonempty group always has positive weight, including the sentinel
//! weight for a group that must be emitted alone. The verification harness
//! checks the buffer, ordered outputs and arithmetic at both transitions.

pub(super) fn push<T>(
    batches: &mut Vec<Vec<T>>,
    mut pending: Vec<T>,
    mut group: Vec<T>,
    mut bytes: usize,
    size: usize,
    cap: usize,
) -> (Vec<T>, usize)
// proof: batch
{
    if !pending.is_empty() && size > cap - bytes {
        batches.push(pending);
        pending = Vec::new();
        bytes = 0;
    }
    if size >= cap {
        batches.push(group);
    } else {
        pending.append(&mut group);
        bytes += size;
    }
    (pending, bytes)
}

pub(super) fn finish<T>(mut batches: Vec<Vec<T>>, pending: Vec<T>) -> Vec<Vec<T>>
// proof: finish
{
    if !pending.is_empty() {
        batches.push(pending);
    }
    batches
}
