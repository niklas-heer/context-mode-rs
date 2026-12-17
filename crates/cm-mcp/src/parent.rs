//! Notice when the process that started us dies (LC-4). On Linux this sleeps in the kernel and costs nothing.

use std::sync::mpsc::Sender;

use crate::core::End;

#[cfg(unix)]
pub fn watch(end: Sender<End>) {
    use rustix::process::getppid;

    let Some(parent) = getppid() else {
        return;
    };
    let wait = move || {
        wait_for_exit(parent);
        let _ = end.send(End::ParentDied);
    };
    // Without a thread the end of the input is still noticed.
    let _ = std::thread::Builder::new()
        .name("ctx-parent".to_owned())
        .spawn(wait);
}

#[cfg(not(unix))]
pub fn watch(_end: Sender<End>) {}

#[cfg(unix)]
fn wait_for_exit(parent: rustix::process::Pid) {
    use rustix::process::getppid;

    #[cfg(target_os = "linux")]
    if let Ok(fd) = rustix::process::pidfd_open(parent, rustix::process::PidfdFlags::empty()) {
        use rustix::event::{PollFd, PollFlags, poll};
        while getppid() == Some(parent) {
            if matches!(poll(&mut [PollFd::new(&fd, PollFlags::IN)], None), Err(e) if e != rustix::io::Errno::INTR)
            {
                break;
            }
        }
    }
    while getppid() == Some(parent) {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}
