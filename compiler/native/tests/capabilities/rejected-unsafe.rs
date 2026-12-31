// capability: rejected: `unsafe` blocks under `#![forbid(unsafe_code)]`
// expect: L0404
#![forbid(unsafe_code)]

fn main() {
    let x = 1;
    let p = &x as *const i32;
    println!("{}", unsafe { *p });
}
