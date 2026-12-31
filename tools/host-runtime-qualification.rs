//! Standalone host contracts: actual IPC and process behavior, without a compiler SDK.
//! Run on every admitted Unix host with LUST_BUILD_HASH set at compilation.
#[path = "../src/owned_child.rs"]
mod owned_child;
#[path = "../compiler/native/src/protocol.rs"]
mod protocol;

mod intern {
    pub type FxMap<K, V> = std::collections::HashMap<K, V>;
}
#[path = "../compiler/native/src/resolve/prefetch.rs"]
mod prefetch;

#[cfg(test)]
mod tests {
    use crate::protocol;
    use std::io::{BufReader, Write};
    #[cfg(target_os = "linux")]
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    struct Temporary(PathBuf);
    impl Temporary {
        fn new(name: &str) -> Self {
            let root = std::path::Path::new("/tmp").join(format!("lustr-host-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn request_reaches_a_socket_in_a_long_directory() {
        let root = Temporary::new("long-request");
        let directory = root.0.join("a".repeat(90));
        std::fs::create_dir(&directory).unwrap();
        let source = root.0.join("main.rs");
        let socket = directory.join("daemon.sock");
        #[cfg(target_os = "linux")]
        let handle = std::fs::File::open(&directory).unwrap();
        #[cfg(target_os = "linux")]
        let short = PathBuf::from(format!("/proc/self/fd/{}/daemon.sock", handle.as_raw_fd()));
        #[cfg(target_os = "macos")]
        let short = protocol::host_runtime::DaemonSocket::resolve(&socket).unwrap().path().to_owned();
        let listener = UnixListener::bind(&short).unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        protocol::read_request(&mut BufReader::new(&stream)).expect("complete protocol request");
                        stream.write_all(format!("0 0 0 {}\n", protocol::build_id()).as_bytes()).unwrap();
                        return true;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return false,
                }
            }
        });
        let args = vec!["check".to_owned(), source.to_str().unwrap().to_owned()];
        let Some(protocol::Invocation::Compile { req, .. }) = protocol::parse_args(&args) else {
            panic!("check request");
        };
        let answer = protocol::request(&socket, &req);
        let reached = server.join().unwrap();
        std::fs::remove_file(&short).unwrap();
        assert!(reached, "the request never reached the bound socket");
        assert_eq!(answer.expect("complete native exchange").map(|response| response.code), Some(0));
    }

    #[test]
    fn accepted_request_with_a_lost_or_invalid_reply_is_terminal() {
        let root = Temporary::new("lost-reply");
        let args = vec!["check".to_owned(), root.0.join("main.rs").to_str().unwrap().to_owned()];
        let Some(protocol::Invocation::Compile { req, .. }) = protocol::parse_args(&args) else { panic!("check request"); };
        for (index, reply) in [
            Vec::new(),
            b"0 0 0\n".to_vec(),
            b"0 0 0 another-build\n".to_vec(),
            format!("0 1 0 {}\n", protocol::build_id()).into_bytes(),
            format!("0 0 1 {}\n", protocol::build_id()).into_bytes(),
        ].into_iter().enumerate() {
            let socket = root.0.join(format!("reply-{index}.sock"));
            let listener = UnixListener::bind(&socket).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                protocol::read_request(&mut BufReader::new(&stream)).expect("daemon accepted the complete request");
                stream.write_all(&reply).unwrap();
            });
            assert!(protocol::request(&socket, &req).is_err(), "an executed request cannot become a daemon miss");
            server.join().unwrap();
            assert!(socket.exists(), "an ambiguous peer reply must not unlink the endpoint");
        }
    }

    #[test]
    fn source_prefetch_reads_only_after_the_ready_marker() {
        if std::env::var_os("LUSTR_PREFETCH_CHILD").is_some() {
            let state = PathBuf::from(std::env::var_os("LUSTR_PREFETCH_CHILD").unwrap());
            crate::prefetch::start(&state);
            let sources = crate::prefetch::take().expect("prefetch thread");
            let path = state.join("source.rs");
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[&path], "published source\n");
            return;
        }
        let root = Temporary::new("source-prefetch");
        let source = root.0.join("source.rs");
        std::fs::write(&source, "before publication\n").unwrap();
        std::fs::write(root.0.join("sources"), format!("{}\n", source.display())).unwrap();
        let ready = root.0.join("ready");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["tests::source_prefetch_reads_only_after_the_ready_marker", "--exact", "--nocapture"])
            .env("LUSTR_PREFETCH_CHILD", &root.0)
            .env(protocol::SOURCES_READY_ENV, &ready)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(child.try_wait().unwrap().is_none(), "prefetch bypassed source readiness");
        std::fs::write(&source, "published source\n").unwrap();
        std::fs::write(&ready, b"").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                let output = child.wait_with_output().unwrap();
                panic!("prefetch did not complete: {}", String::from_utf8_lossy(&output.stderr));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn source_read_advice_preserves_file_bytes_and_cursor() {
        use std::io::{Read, Seek, SeekFrom};
        let root = Temporary::new("read-advice");
        let source = root.0.join("source.rs");
        std::fs::write(&source, b"prefix published source\n").unwrap();
        let mut file = std::fs::File::open(&source).unwrap();
        file.seek(SeekFrom::Start(7)).unwrap();
        protocol::host_runtime::advise_source_read(&file).unwrap();
        assert_eq!(file.stream_position().unwrap(), 7);
        let mut observed = String::new();
        file.read_to_string(&mut observed).unwrap();
        assert_eq!(observed, "published source\n");
        assert_eq!(std::fs::read(&source).unwrap(), b"prefix published source\n");
    }

    #[test]
    fn host_abi_matches_native_headers() {
        use protocol::host_runtime as host;
        let root = Temporary::new("abi");
        let source = root.0.join("abi.c");
        let binary = root.0.join("abi");
        std::fs::write(
            &source,
            r#"
#include <stdio.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/un.h>
#include <sys/socket.h>
#include <poll.h>
#include <dlfcn.h>
#include <stddef.h>
#include <fcntl.h>
int main(void) {
    printf("%zu %zu %zu %d %d %d %d %zu %zu %d %d %d %d\n",
        sizeof(sigset_t), sizeof(siginfo_t), _Alignof(siginfo_t),
        SIG_BLOCK, SIG_SETMASK, WNOWAIT, RTLD_NOW | RTLD_LOCAL,
        sizeof(((struct sockaddr_un *)0)->sun_path), sizeof(nfds_t), P_PID, WEXITED, MSG_PEEK, MSG_DONTWAIT);
#ifdef __APPLE__
    printf("%d %zu %zu %zu\n", F_RDADVISE, sizeof(struct radvisory),
        _Alignof(struct radvisory), offsetof(struct radvisory, ra_count));
#endif
    return 0;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc").arg(&source).arg("-o").arg(&binary).output().unwrap();
        assert!(compiled.status.success(), "{}", String::from_utf8_lossy(&compiled.stderr));
        let output = std::process::Command::new(binary).output().unwrap();
        assert!(output.status.success());
        let values: Vec<usize> = std::str::from_utf8(&output.stdout).unwrap().split_whitespace().map(|v| v.parse().unwrap()).collect();
        assert_eq!(values.len(), if cfg!(target_os = "macos") { 17 } else { 13 });
        assert_eq!(values[0], std::mem::size_of::<host::SigSet>());
        assert!(values[1] <= std::mem::size_of::<[u64; 16]>());
        assert!(values[2] <= std::mem::align_of::<[u64; 16]>());
        assert_eq!(
            &values[3..13],
            &[
                host::SIG_BLOCK as usize,
                host::SIG_SETMASK as usize,
                host::WNOWAIT as usize,
                host::RTLD_NOW_LOCAL as usize,
                host::SOCKET_PATH_CAPACITY,
                std::mem::size_of::<host::PollCount>(),
                1,
                4,
                host::MSG_PEEK as usize,
                host::MSG_DONTWAIT as usize,
            ]
        );
        #[cfg(target_os = "macos")]
        assert_eq!(&values[13..], &[
            host::READ_ADVICE_COMMAND as usize,
            std::mem::size_of::<host::ReadAdvice>(),
            std::mem::align_of::<host::ReadAdvice>(),
            std::mem::offset_of!(host::ReadAdvice, count),
        ]);
    }
}
