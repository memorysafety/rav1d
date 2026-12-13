#![cfg(all(unix, feature = "bitdepth_8"))]

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn decoder(threads: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dav1d"));
    cmd.args(["--threads", threads, "--framedelay", threads])
        .args(["-q", "--muxer", "yuv", "-o", "-", "-i"])
        .arg("../tests/dav1d-test-data/8-bit/cdfupdate/av1-1-b8-04-cdfupdate.ivf");
    cmd
}

fn check_interrupt(threads: &str, signal: libc::c_int) {
    let first = decoder(threads).args(["--limit", "1"]).output().unwrap();
    assert!(first.status.success());
    assert_eq!(first.stdout.len(), 352 * 288 * 3 / 2);

    let mut child = decoder(threads)
        .arg("--realtime=1/30")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    // Wait for actual output so the handlers are installed. Realtime pacing
    // gives us time to signal the decoder before it starts the second frame.
    let mut output = child.stdout.take().unwrap();
    let (ready, started) = mpsc::channel();
    let (resume, drain) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut frame = vec![0];
        output.read_exact(&mut frame).unwrap();
        ready.send(()).unwrap();
        drain.recv().unwrap();
        output.read_to_end(&mut frame).unwrap();
        frame
    });

    let timeout = Duration::from_secs(5);
    if started.recv_timeout(timeout).is_err() {
        let _ = child.kill();
        panic!("no frame data from decoder: {}", child.wait().unwrap());
    }
    // SAFETY: The child is owned by this test and has not been reaped.
    let result = unsafe { libc::kill(child.id().try_into().unwrap(), signal) };
    resume.send(()).unwrap();
    let deadline = Instant::now() + timeout;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("decoder did not exit after signal {signal}");
        }
        thread::sleep(Duration::from_millis(10));
    }

    let status = child.wait().unwrap();
    let frame = reader.join().unwrap();
    assert_eq!(result, 0, "failed to send signal {signal}");
    assert_eq!(status.code(), Some(1), "unexpected termination: {status}");
    assert_eq!(frame.len(), first.stdout.len());
    assert!(
        frame == first.stdout,
        "interrupted frame differs from --limit 1"
    );
}

#[test]
fn sigint_finishes_current_frame() {
    check_interrupt("1", libc::SIGINT);
}

#[test]
fn sigterm_finishes_current_frame_during_flush() {
    // With two frame threads both frames are delayed until the flush loop.
    check_interrupt("2", libc::SIGTERM);
}
