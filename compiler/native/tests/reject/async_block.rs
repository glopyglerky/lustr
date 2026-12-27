// expect: L0405
fn main() {
    let _future = async { let _closure = || core::future::ready(1).await; };
}
