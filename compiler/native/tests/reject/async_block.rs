// expect: L0405
fn main() {
    let _future = async { let _closure = async || core::future::ready(1).await; };
}
