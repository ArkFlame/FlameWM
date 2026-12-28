//! Live device signal: kernel uevents for the block subsystem plus mount-table changes.
//! A helper thread blocks in `poll`; either source wakes the owner once the burst has been quiet for `QUIET`.
//! The explorer reloads its sidebar on the signal, and the session runs the removable remount pass on it.
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with};

/// Udisks mounts a new disk after its uevents, so a burst of events settles before the owner reacts.
pub const QUIET: Duration = Duration::from_millis(300);
/// Netlink group the kernel multicasts uevents on (udev's rebroadcast group is 2 and is not needed).
const KERNEL_UEVENT_GROUP: u32 = 1;

/// True when a kernel uevent datagram belongs to the block subsystem: its NUL-separated fields include `SUBSYSTEM=block`.
#[must_use]
pub fn is_block_uevent(datagram: &[u8]) -> bool {
    datagram
        .split(|byte| *byte == 0)
        .any(|field| field == b"SUBSYSTEM=block")
}

/// True when a kernel uevent datagram belongs to the power-supply class: a battery or AC adapter
/// changed state. Each such uevent is the signal to read sysfs again, instead of polling for it.
#[must_use]
pub fn is_power_supply_uevent(datagram: &[u8]) -> bool {
    datagram
        .split(|byte| *byte == 0)
        .any(|field| field == b"SUBSYSTEM=power_supply")
}

/// True when a kernel uevent datagram belongs to the rfkill class: a radio switch (Bluetooth, Wi-Fi, …)
/// changed state. The kernel emits one on every switch change, so it replaces polling the sysfs switch.
#[must_use]
pub fn is_rfkill_uevent(datagram: &[u8]) -> bool {
    datagram
        .split(|byte| *byte == 0)
        .any(|field| field == b"SUBSYSTEM=rfkill")
}

/// The kernel uevent classes the session reacts to, from one drain of the socket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KernelEvents {
    /// A battery or AC adapter changed state.
    pub power_supply: bool,
    /// A radio switch changed state, so a Bluetooth block may have been applied or lifted.
    pub rfkill: bool,
}

/// Opens the kernel uevent multicast socket, non-blocking, for a calloop readiness source. The caller
/// owns it and drains it with [`drain_kernel_events`]. Fails in a sandbox without netlink, where the
/// caller falls back to its timer.
pub fn open_kernel_uevents() -> io::Result<OwnedFd> {
    uevent_socket()
}

/// Reads every queued uevent from a socket from [`open_kernel_uevents`] and reports which classes
/// arrived. Stops at the first would-block, so it never waits.
#[must_use]
pub fn drain_kernel_events(socket: &OwnedFd) -> KernelEvents {
    let mut buffer = [0_u8; 8192];
    let mut events = KernelEvents::default();
    while let Ok((_, len)) = recv(socket, &mut buffer[..], RecvFlags::empty()) {
        let datagram = &buffer[..len];
        events.power_supply |= is_power_supply_uevent(datagram);
        events.rfkill |= is_rfkill_uevent(datagram);
    }
    events
}

fn uevent_socket() -> io::Result<OwnedFd> {
    let fd = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(netlink::KOBJECT_UEVENT),
    )?;
    bind(&fd, &SocketAddrNetlink::new(0, KERNEL_UEVENT_GROUP))?;
    Ok(fd)
}

/// Reads every queued uevent; returns true when one of them concerns a block device.
fn drain_uevents(socket: &OwnedFd, buffer: &mut [u8]) -> bool {
    let mut block = false;
    while let Ok((_, len)) = recv(socket, &mut buffer[..], RecvFlags::empty()) {
        block |= is_block_uevent(&buffer[..len]);
    }
    block
}

/// Stops a poll-loop watch thread: writes the stop pipe, then joins. Owner of the drop rule shared by
/// every helper-thread watch (`device_watch`, explorer `refresh`).
pub fn stop_and_join(stop_tx: &OwnedFd, thread: Option<JoinHandle<()>>) {
    let _ = rustix::io::write(stop_tx, &[1]);
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}

/// Pause between attempts after a failed `poll`, so a persistent error cannot spin the watch thread.
pub const POLL_RETRY_PAUSE: Duration = Duration::from_secs(1);

/// Waits up to `pause` for the stop pipe and reports whether the watch must end. A failed wait sleeps
/// the same pause and reports no stop, so the caller's retry loop stays paced.
pub fn stop_requested_within(stop_rx: &OwnedFd, pause: Duration) -> bool {
    let mut fds = [PollFd::new(stop_rx, PollFlags::IN)];
    let timeout = Timespec {
        tv_sec: pause.as_secs() as _,
        tv_nsec: pause.subsec_nanos().into(),
    };
    match poll(&mut fds, Some(&timeout)) {
        Ok(_) => fds[0]
            .revents()
            .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR),
        Err(_) => {
            thread::sleep(pause);
            false
        }
    }
}

/// Owns the watch thread. Dropping it writes the stop pipe and joins the thread.
pub struct DeviceWatch {
    stop_tx: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl DeviceWatch {
    /// Without a uevent socket (no netlink in a sandbox), mount-table changes still signal.
    pub fn spawn(notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let uevents = uevent_socket().ok();
        let mounts = File::open("/proc/self/mountinfo")?;
        // CLOEXEC: the stop pipe must not leak into children spawned by the session.
        let (stop_rx, stop_tx) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(io::Error::from)?;
        let thread = thread::Builder::new()
            .name("device-watch".into())
            .spawn(move || {
                let mut buffer = [0_u8; 8192];
                let mut pending: Option<Instant> = None;
                // The watched descriptors never change: build the poll set once instead of a
                // fresh `Vec` on every wakeup of this blocking thread.
                let mut fds = vec![
                    PollFd::new(&stop_rx, PollFlags::IN),
                    PollFd::new(&mounts, PollFlags::PRI),
                ];
                if let Some(socket) = &uevents {
                    fds.push(PollFd::new(socket, PollFlags::IN));
                }
                let mut poll_failing = false;
                loop {
                    let timeout = pending.map(|since| {
                        let left = QUIET.saturating_sub(since.elapsed());
                        Timespec {
                            tv_sec: left.as_secs() as _,
                            tv_nsec: left.subsec_nanos().into(),
                        }
                    });
                    match poll(&mut fds, timeout.as_ref()) {
                        Ok(_) => poll_failing = false,
                        Err(Errno::INTR) => continue,
                        Err(error) => {
                            // Ending the thread here left mount and device changes unseen for the rest of
                            // the session. Retry on a pause instead, and log only the first failure of a run.
                            if !poll_failing {
                                eprintln!(
                                    "flamewm-integrations-linux: device watch poll failed, retrying: {error}"
                                );
                                poll_failing = true;
                            }
                            if stop_requested_within(&stop_rx, POLL_RETRY_PAUSE) {
                                break;
                            }
                            continue;
                        }
                    }
                    if fds[0]
                        .revents()
                        .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
                    {
                        break;
                    }
                    // The kernel flags a mount-table change as PRI/ERR on this fd; it is requested with PRI only.
                    if fds[1].revents().intersects(PollFlags::PRI | PollFlags::ERR) {
                        pending.get_or_insert_with(Instant::now);
                    }
                    if let (Some(socket), Some(ready)) = (&uevents, fds.get(2)) {
                        let revents = ready.revents();
                        // A netlink queue overrun reports ERR and drops uevents, which may have been block
                        // ones. Draining clears the error, and the overrun itself counts as a change. Without
                        // this, ERR alone kept `poll` returning at once and the thread spun.
                        if revents.intersects(PollFlags::IN | PollFlags::ERR) {
                            let block = drain_uevents(socket, &mut buffer);
                            if block || revents.intersects(PollFlags::ERR) {
                                pending.get_or_insert_with(Instant::now);
                            }
                        }
                    }
                    if pending.is_some_and(|since| since.elapsed() >= QUIET) {
                        pending = None;
                        notify();
                    }
                }
            })?;
        Ok(Self {
            stop_tx,
            thread: Some(thread),
        })
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        // Signal the stop pipe, then detach instead of joining: the thread may be inside `notify`, a
        // remount pass that can block on udisks for up to a minute per device, and joining would stall
        // the dropping caller for that long. The poll loop sees the stop byte and exits on its own.
        let _ = rustix::io::write(&self.stop_tx, &[1]);
        drop(self.thread.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_power_supply_uevents_refresh_the_battery() {
        let battery = b"change@/devices/platform/x/power_supply/BAT0\0ACTION=change\0SUBSYSTEM=power_supply\0";
        let block = b"add@/devices/x/block/sdb\0ACTION=add\0SUBSYSTEM=block\0";
        assert!(is_power_supply_uevent(battery));
        assert!(!is_power_supply_uevent(block));
        assert!(!is_power_supply_uevent(b"SUBSYSTEM=power_supplyx\0"));
    }

    #[test]
    fn only_rfkill_uevents_reread_the_radio_switch() {
        let switch = b"change@/devices/platform/x/rfkill0\0ACTION=change\0SUBSYSTEM=rfkill\0";
        let battery = b"change@/devices/platform/x/power_supply/BAT0\0SUBSYSTEM=power_supply\0";
        assert!(is_rfkill_uevent(switch));
        assert!(!is_rfkill_uevent(battery));
        assert!(!is_rfkill_uevent(b"SUBSYSTEM=rfkillx\0"));
    }

    #[test]
    fn stop_requested_within_reports_the_stop_byte_and_otherwise_times_out() {
        let (stop_rx, stop_tx) = rustix::pipe::pipe().expect("pipe");
        assert!(!stop_requested_within(&stop_rx, Duration::from_millis(10)));
        rustix::io::write(&stop_tx, &[1]).expect("write stop byte");
        assert!(stop_requested_within(&stop_rx, Duration::from_millis(10)));
    }

    #[test]
    fn only_block_subsystem_uevents_wake_the_sidebar() {
        let block = b"add@/devices/pci0000:00/usb1/1-1/block/sdb\0ACTION=add\0DEVNAME=sdb\0SUBSYSTEM=block\0";
        let usb =
            b"add@/devices/pci0000:00/usb1/1-1\0ACTION=add\0SUBSYSTEM=usb\0DEVTYPE=usb_device\0";
        assert!(is_block_uevent(block));
        assert!(!is_block_uevent(usb));
        assert!(!is_block_uevent(b"SUBSYSTEM=blockx\0"));
    }
}
