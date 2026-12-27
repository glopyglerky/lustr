// capability: rejected: `async` methods and closures
// expect: L0405
struct Service;
impl Service {
    async fn run() -> u32 { 1 }
}
fn main() {}
