//! Dev-socket listener for the manual Microsoft-binary lanes (issue #128):
//! the NOTEPAD.exe probe prints every `ApiCall` frame, so a guest that
//! stalls before its caption names the first export it stalls on. The lane
//! harnesses in the suite already fold this in; this example runs the same
//! capture beside a hand-run loader:
//!
//! ```text
//! cargo run --example dev_listen /tmp/dev.sock 25 &
//! RINE_DEV_SOCKET=/tmp/dev.sock rine NOTEPAD.exe
//! ```
use rine_channel::{DevEvent, DevFrame, DevReceiver};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let socket = std::path::PathBuf::from(&args[1]);
    let duration = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(25u64);
    let mut receiver = DevReceiver::bind(&socket).expect("listen then accept");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(duration);
    while std::time::Instant::now() < deadline {
        match receiver.recv_frame() {
            Ok(DevFrame::Event(event)) => match &event {
                DevEvent::ApiCall {
                    dll,
                    name,
                    maturity,
                    retval,
                    ..
                } => println!("call {dll}!{name} [{maturity}] -> {retval:?}"),
                other => println!("event: {other:?}"),
            },
            Ok(DevFrame::Answer(_)) => {}
            Err(err) => {
                eprintln!("recv: {err}");
                break;
            }
        }
    }
}
