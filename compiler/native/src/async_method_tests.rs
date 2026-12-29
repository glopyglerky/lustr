use crate::driver::{self, Cmd, Request, Session, SessionKey};
use std::{fs, path::PathBuf, process::Command};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn exercise(cases: &[(&str, Result<&str, &str>)]) {
    let dir = std::env::temp_dir().join(format!("lust-async-method-{}-{:?}", std::process::id(), std::thread::current().id()));
    fs::create_dir(&dir).unwrap();
    let scratch = Scratch(dir);
    let file = scratch.0.join("main.rs");
    let key = SessionKey::synthetic(&file, false);
    let mut session = Session::new(scratch.0.join("obj"), true, key.clone());
    let req = Request {
        cmd: Cmd::Build,
        session: key,
        file,
        out: scratch.0.join("program"),
        json: false,
        timings: false,
        debug: false,
        emit_c: None,
        max_errors: 20,
        run_args: None,
        harness: false,
        cc: false,
        library_options: Default::default(),
        client: Default::default(),
    };
    for &(source, expected) in cases {
        fs::write(&req.file, source).unwrap();
        let previous = fs::read(&req.out).ok();
        let response = driver::compile(&req, &mut session);
        if let Ok(expected) = expected {
            assert_eq!(response.code, 0, "{source}\n{}", response.stderr);
            let output = Command::new(&req.out).output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, expected.as_bytes());
            assert!(output.stderr.is_empty(), "{output:?}");
        } else {
            assert_eq!(response.code, 1, "{source}\n{}", response.stderr);
            assert!(response.stderr.contains(expected.unwrap_err()), "{}", response.stderr);
            assert_eq!(fs::read(&req.out).ok(), previous);
        }
    }
}

#[test]
fn generic_async_method_infers_output_through_await_and_rechecks_edits() {
    crate::pool::thread("async-associated")
        .spawn(|| {
            let source = r#"use std::{future::Future, task::{Context, Poll, Waker}};
struct Mail;
impl Mail {
    pub async fn deliver<T>(value: T) -> T { std::future::ready(value).await }
}
type Word = u64;
fn adjust(n: Word) -> Word { n + 2 }
async fn receive() -> Word {
    let apply = std::hint::black_box(adjust as fn(Word) -> Word);
    apply(Mail::deliver(40).await)
}
fn main() {
    let mut task = Box::pin(receive());
    let mut cx = Context::from_waker(Waker::noop());
    let Poll::Ready(n) = task.as_mut().poll(&mut cx) else { panic!() };
    let mut flag = Box::pin(Mail::deliver(true));
    assert!(matches!(flag.as_mut().poll(&mut cx), Poll::Ready(true)));
    println!("{n}");
}
"#;
            // The second await resolves to u64 before the first one's
            // type is known. Each opaque Future carries its own Output.
            let independent = source.replace(
                "apply(Mail::deliver(40).await)",
                r#"let small = Mail::deliver(-2).await;
    let large = Mail::deliver(42).await;
    let word: Word = large;
    let adjustment: i16 = small;
    apply(word - (-adjustment) as Word)"#,
            );
            let reassigned = source
                .replace("let apply", "let mut apply")
                .replace("deliver(40)", "deliver({ apply = other; 40 })")
                .replace("fn adjust", "fn other(n: Word) -> Word { n - 2 }\nfn adjust");
            exercise(&[
                (source, Ok("42\n")),
                (&source.replace("ready(value)", "ready(false)"), Err("L0110")),
                (&source.replace("std::future::ready(value).await", "let _moved = std::future::ready(value).await; value"), Err("L0301")),
                (&source.replace("deliver(40)", "deliver(false)"), Err("L0110")),
                (&source.replace("n + 2", "n + 3"), Ok("43\n")),
                (&reassigned, Ok("42\n")),
                (&independent, Ok("42\n")),
            ]);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn generic_receiver_is_owned_until_poll_or_cancellation() {
    crate::pool::thread("async-receiver")
        .spawn(|| {
            let source = r#"use std::{future::{poll_fn, Future}, task::{Context, Poll, Waker}};
struct Ticket { id: u32 }
impl Drop for Ticket {
    fn drop(&mut self) { println!("drop {}", self.id); }
}
impl Ticket {
    async fn select<T>(self, value: T) -> T {
        let mut waiting = true;
        poll_fn(move |_| {
            if waiting {
                waiting = false;
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        }).await;
        value
    }
}
fn main() {
    let unused = Ticket { id: 1 }.select(0u64);
    println!("created");
    drop(unused);
    let mut cx = Context::from_waker(Waker::noop());
    let mut task = Box::pin(Ticket { id: 2 }.select(42u64));
    assert!(task.as_mut().poll(&mut cx).is_pending());
    println!("waiting");
    let Poll::Ready(n) = task.as_mut().poll(&mut cx) else { panic!() };
    println!("{n}");
}
"#;
            exercise(&[(source, Ok("created\ndrop 1\nwaiting\ndrop 2\n42\n"))]);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn immediate_await_preserves_partial_moves_and_sibling_destruction() {
    crate::pool::thread("async-partial-move")
        .spawn(|| {
            let source = r#"use std::{future::Future, task::{Context, Poll, Waker}};
struct Ticket(u32);
impl Drop for Ticket {
    fn drop(&mut self) { println!("drop {}", self.0); }
}
struct Reply<T>(T, Ticket);
impl<T> Reply<T> {
    async fn into_value(self) -> T { core::future::ready(self.0).await }
}
fn main() {
    let unused = Reply(Ticket(1), Ticket(2)).into_value();
    println!("created");
    drop(unused);
    let mut cx = Context::from_waker(Waker::noop());
    let mut task = Box::pin(Reply(Ticket(3), Ticket(4)).into_value());
    let Poll::Ready(ticket) = task.as_mut().poll(&mut cx) else { panic!() };
    println!("ready {}", ticket.0);
    drop(ticket);
}
"#;
            let expected = "created\ndrop 1\ndrop 2\ndrop 4\nready 3\ndrop 3\n";
            exercise(&[
                (source, Ok(expected)),
                (&source.replace("core::future::ready", "std::future::ready"), Ok(expected)),
                (&source.replace("core::future::ready(self.0).await", "let x = core::future::ready(self.0).await; self.0"), Err("L0301")),
            ]);
        })
        .unwrap()
        .join()
        .unwrap();
}
