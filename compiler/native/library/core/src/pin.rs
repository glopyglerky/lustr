// Pin reborrowing adapted from Rust 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494,
// library/core/src/pin.rs (MIT OR Apache-2.0).
use core::future::Future;
use core::task::{Context, Poll};
pub struct Pin<P> { __lustr_pointer: P }

// The checker resolves the canonical Box::pin associated function to
// this definition, preserving Box allocation and ordinary drop glue.
pub fn __lustr_box_pin<T>(value: T) -> Pin<Box<T>> {
    Pin { __lustr_pointer: Box::new(value) }
}
impl<'a,T> Pin<&'a mut T> {
    pub fn as_mut(&mut self) -> Pin<&mut T> {
        Pin { __lustr_pointer: &mut *self.__lustr_pointer }
    }
    pub fn poll(mut self, cx: &mut Context<'_>) -> Poll<T::Output> where T: Future {
        self.__lustr_pointer.__lustr_resume(cx)
    }
}
impl<T> Pin<Box<T>> {
    pub fn as_mut(&mut self) -> Pin<&mut T> {
        Pin { __lustr_pointer: &mut *self.__lustr_pointer }
    }
}
