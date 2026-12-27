// Ready and Pending adapted from Rust 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494,
// library/core/src/future/{future,ready,pending}.rs (MIT OR Apache-2.0).
use core::task::{Poll, Context};
use core::marker::PhantomData;

// Native pin adapters call this internal method through a unique borrow.
// No saved pointer into a moved frame or foreign Future ABI is assumed.
pub trait Future {
    type Output;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<Self::Output>;
}

pub struct Ready<T>(Option<T>);
pub fn ready<T>(t: T) -> Ready<T> { Ready(Some(t)) }
impl<T> Ready<T> {
    pub fn into_inner(self) -> T {
        self.0.expect("`into_inner()` should not be called on `Ready` after completion") //@ core/src/future/ready.rs:46:16
    }
}
impl<T> Future for Ready<T> {
    type Output = T;
    fn __lustr_resume(&mut self, _cx: &mut Context<'_>) -> Poll<T> {
        Poll::Ready(self.0.take().expect("`Ready` should not be polled after completion")) //@ core/src/future/ready.rs:23:35
    }
}

pub struct Pending<T> { marker: PhantomData<T> }
pub fn pending<T>() -> Pending<T> { Pending { marker: PhantomData } }
impl<T> Future for Pending<T> {
    type Output = T;
    fn __lustr_resume(&mut self, _cx: &mut Context<'_>) -> Poll<T> { Poll::Pending }
}

// Like core::future::poll_fn, retain one closure and pass it the
// current poll's context. The closure itself can transition from Pending
// to Ready without saving a reference to the waker or the parent frame.
pub struct PollFn<F> { f: F }
pub fn poll_fn<T,F: FnMut(&mut Context<'_>) -> Poll<T>>(f: F) -> PollFn<F> {
    PollFn { f }
}
impl<T,F: FnMut(&mut Context<'_>) -> Poll<T>> Future for PollFn<F> {
    type Output = T;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<T> {
        (self.f)(cx)
    }
}

// Inline awaits use the concrete Ready contract. An arbitrary future
// cannot be unwrapped by guessing that it is always immediately ready.
pub fn __lustr_ready<T>(r: Ready<T>) -> T { r.into_inner() }

// Re-polling a completed compiler-generated frame is a panic. Rust
// locates that panic at the async source span, which these library
// adapters do not yet carry. Keep that gap explicit for generated frames.
pub struct Deferred<F,T> { run: Option<F>, output: PhantomData<T> }
pub fn __lustr_defer<F: FnOnce() -> T,T>(f: F) -> Deferred<F,T> {
    Deferred { run: Some(f), output: PhantomData }
}
impl<T,F: FnOnce() -> T> Future for Deferred<F,T> {
    type Output = T;
    fn __lustr_resume(&mut self, _cx: &mut Context<'_>) -> Poll<T> {
        let run = self.run.take().expect("async block resumed after completion"); //@ gap
        Poll::Ready(run())
    }
}

// proof: frame start
fn release_child<A,T>(child: &mut Option<A>, state: Poll<T>) -> Poll<T>
// proof: release
{
    match state {
        Poll::Pending => Poll::Pending,
        Poll::Ready(value) => {
            *child = None;
            Poll::Ready(value)
        }
    }
}

fn take_action<F,T>(action: &mut Option<F>, state: Poll<T>) -> Poll<(F, T)>
// proof: action
{
    match state {
        Poll::Pending => Poll::Pending,
        Poll::Ready(value) => Poll::Ready((action.take().unwrap(), value)), //@ never
    }
}
// proof: frame end

// The enclosing Forward or preceding continuation creates this child
// during poll. Drop the child before running the continuation, or before
// dropping the retained locals in the continuation on cancellation.
pub struct Then<A,F,T> {
    child: Option<A>,
    run: Option<F>,
    output: PhantomData<T>,
}
pub fn __lustr_then<A: Future,F: FnOnce(A::Output) -> T,T>(child:A,f:F) -> Then<A,F,T> {
    Then { child: Some(child), run: Some(f), output: PhantomData }
}
impl<A: Future,F: FnOnce(A::Output) -> T,T> Future for Then<A,F,T> {
    type Output = T;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<T> {
        let state = self.child.as_mut().expect("async block resumed after completion").__lustr_resume(cx); //@ gap
        let step = release_child(&mut self.child, state);
        match take_action(&mut self.run, step) {
            Poll::Pending => Poll::Pending,
            Poll::Ready((run, value)) => Poll::Ready(run(value)),
        }
    }
}

// When a continuation constructs another frame, start polling it in
// the same call. Once installed, only that frame can be polled again.
pub struct Chain<A,F,B> {
    first: Option<Then<A,F,B>>,
    next: Option<B>,
}
pub fn __lustr_chain<A: Future,F: FnOnce(A::Output) -> B,B: Future>(child:A,f:F) -> Chain<A,F,B> {
    Chain { first: Some(__lustr_then(child, f)), next: None }
}
impl<A: Future,F: FnOnce(A::Output) -> B,B: Future> Future for Chain<A,F,B> {
    type Output = B::Output;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<B::Output> {
        if let Some(first) = self.first.as_mut() {
            match first.__lustr_resume(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(next) => {
                    self.first = None;
                    self.next = Some(next);
                }
            }
        }
        let state = self.next.as_mut().expect("async block resumed after completion").__lustr_resume(cx); //@ gap
        release_child(&mut self.next, state)
    }
}

// A tail await forwards the actual child output. Keep the child alive
// between polls and release it when it completes, before returning Ready.
pub struct Forward<S,A> { start: Option<S>, child: Option<A> }
pub fn __lustr_forward<S: FnOnce() -> A,A: Future>(s: S) -> Forward<S,A> {
    Forward { start: Some(s), child: None }
}
impl<S: FnOnce() -> A,A: Future> Future for Forward<S,A> {
    type Output = A::Output;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<A::Output> {
        if let Some(start) = self.start.take() {
            self.child = Some(start());
        }
        let state = self.child.as_mut().expect("async block resumed after completion").__lustr_resume(cx); //@ gap
        release_child(&mut self.child, state)
    }
}
