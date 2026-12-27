// Adapted from Rust 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494,
// library/core/src/task/{poll,wake}.rs (MIT OR Apache-2.0).
// Only the no-op waker is constructed in this native implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll<T> {
    Ready(T),
    Pending,
}
impl<T> Poll<T> {
    pub fn is_pending(&self) -> bool { matches!(self, Poll::Pending) }
    pub fn is_ready(&self) -> bool { matches!(self, Poll::Ready(_)) }
}

#[derive(Clone)]
pub struct Waker { private: () }
impl Waker {
    pub fn noop() -> &'static Waker { &Waker { private: () } }
    pub fn wake_by_ref(&self) {}
    pub fn wake(self) {}
}
pub struct Context<'a> { waker: &'a Waker }
impl<'a> Context<'a> {
    pub fn from_waker(waker: &'a Waker) -> Context<'a> { Context { waker } }
    pub fn waker(&self) -> &'a Waker { self.waker }
}
