//! The effect order used by Cargo artifact publication. The proof harness
//! inserts postconditions at the markers and checks these same Rust bodies.
//! A failed operation has no continuation. In particular a failed directory
//! sync cannot ask the caller to repeat the preceding renames.

pub(super) enum Step {
    Sidecar(usize),
    Primary,
    Sync,
}

pub(super) enum Decision {
    Continue(Step),
    Failed(usize),
    DurabilityUnknown,
    Durable,
    Invalid,
}

pub(super) fn first(sidecars: usize) -> Step
// proof: first
{
    if sidecars == 0 { Step::Primary } else { Step::Sidecar(0) }
}

pub(super) fn advance(sidecars: usize, step: Step, success: bool) -> Decision
// proof: advance
{
    match step {
        Step::Sidecar(index) => {
            if index >= sidecars {
                Decision::Invalid
            } else if !success {
                Decision::Failed(index)
            } else if index + 1 == sidecars {
                Decision::Continue(Step::Primary)
            } else {
                Decision::Continue(Step::Sidecar(index + 1))
            }
        }
        Step::Primary => {
            if success { Decision::Continue(Step::Sync) } else { Decision::Failed(sidecars) }
        }
        Step::Sync => {
            if success { Decision::Durable } else { Decision::DurabilityUnknown }
        }
    }
}
