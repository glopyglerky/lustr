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

// Inline awaits use the concrete Ready contract. An arbitrary future
// cannot be unwrapped by guessing that it is always immediately ready.
pub fn __lustr_ready<T>(r: Ready<T>) -> T { r.into_inner() }

// Re-polling a completed compiler-generated frame is a panic. Rust
// locates that panic at the async source span, which these library
// adapters do not yet carry. Keep that gap explicit for all three frames.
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

// The first poll creates the child. A pending poll leaves both the
// child and the continuation in the frame. Dropping that frame drops
// the initialized captures without invoking the continuation.
pub struct Then<S,A,F,T> {
    start: Option<S>,
    child: Option<A>,
    run: Option<F>,
    output: PhantomData<T>,
}
pub fn __lustr_then<S: FnOnce() -> A,A: Future,F: FnOnce() -> T,T>(s:S,f:F) -> Then<S,A,F,T> {
    Then { start: Some(s), child: None, run: Some(f), output: PhantomData }
}
impl<S: FnOnce() -> A,A: Future,F: FnOnce() -> T,T> Future for Then<S,A,F,T> {
    type Output = T;
    fn __lustr_resume(&mut self, cx: &mut Context<'_>) -> Poll<T> {
        if let Some(start) = self.start.take() {
            self.child = Some(start());
        }
        let state = self.child.as_mut().expect("async block resumed after completion").__lustr_resume(cx); //@ gap
        match state {
            Poll::Pending => Poll::Pending,
            Poll::Ready(value) => {
                drop(value);
                self.child = None;
                // Only Ready consumes run, and also clears child.
                let run = self.run.take().unwrap(); //@ never
                Poll::Ready(run())
            }
        }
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
        match state {
            Poll::Pending => Poll::Pending,
            Poll::Ready(value) => {
                self.child = None;
                Poll::Ready(value)
            }
        }
    }
}
