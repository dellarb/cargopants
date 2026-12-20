//! Worker sockets (D35, D49): the socket broker in the gateway.
//!
//! Every worker's launcher installs a seccomp user-notification filter for `bind(2)` and
//! `connect(2)`, and hands its listener to the gateway. Each such
//! call then waits here: the gateway reads the address from the worker, checks it, and either
//! answers with its own socket — bound to the worker's one assigned loopback port, or already
//! connecting to that exact destination — injected over the worker's file descriptor
//! (`SECCOMP_ADDFD_FLAG_SETFD`), or with `EACCES`. The worker's own call is never executed, so
//! an address it changes after the check is never used. With egress off every connect is
//! refused. No namespace or host Docker privilege is involved; the broker
//! thread takes the worker's file-system identity (`setfsuid`, D49) to read the call's
//! arguments through `/proc/<pid>`, which the kernel grants only to the same uid.
//!
//! Bind policy: TCP on `127.0.0.1:<assigned port>` only, so no app can listen on another
//! app's port, on another address, or on a UDP port.
//!
//! Allowed: TCP to public unicast addresses (IPv4 and IPv6), and TCP or UDP to the resolvers
//! of the container's `/etc/resolv.conf` on port 53. With `PLATFORM_EGRESS=on` **and**
//! `PLATFORM_LAN_EGRESS=on` (D66), TCP to RFC 1918 and IPv6 unique-local addresses is
//! allowed as well, except this container's own interface addresses (the proxy, the
//! management API and every worker port listen inside it) and cloud metadata. Everything
//! else is refused: loopback (including the management API and sibling workers), CGNAT,
//! link-local (including cloud metadata), multicast, documentation and other reserved
//! ranges. LAN egress never enables egress on its own: it only widens the destinations an
//! already-egress-enabled worker may reach.

use std::{
    ffi::CString,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::UnixStream,
    },
    path::Path,
    sync::{
        Arc, Condvar, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// DNS is the one service reachable on a non-public address, and only on this port.
pub const DNS_PORT: u16 = 53;
/// A worker that connects with a blocking socket waits at most this long (PocketBase's Go
/// runtime always uses non-blocking sockets, so this path is for completeness).
const BLOCKING_CONNECT: Duration = Duration::from_secs(10);

/// What the broker knows about this container's network (D66): the resolvers DNS may use and
/// the addresses that belong to the platform itself.
pub struct Net {
    /// D35: the container's DNS resolvers, the one non-public destination DNS may use.
    pub resolvers: Vec<IpAddr>,
    /// D66: this container's own interface addresses. The proxy, the management API and every
    /// worker port listen inside this container, so none of its own addresses is a legitimate
    /// LAN destination; a worker may reach other hosts and sibling containers, never the
    /// platform's own endpoints by address.
    pub local: Vec<IpAddr>,
}

/// Whether a destination is on the public internet. Anything special-purpose is refused.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public_v4(v4),
            None => public_v6(v6),
        },
    }
}

fn in_v4(ip: Ipv4Addr, net: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits)
    };
    (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(net)) & mask)
}

fn public_v4(ip: Ipv4Addr) -> bool {
    const BLOCKED: &[([u8; 4], u32)] = &[
        ([0, 0, 0, 0], 8),       // "this network"
        ([10, 0, 0, 0], 8),      // RFC 1918
        ([100, 64, 0, 0], 10),   // CGNAT (also some cloud metadata services)
        ([127, 0, 0, 0], 8),     // loopback: management API, sibling workers
        ([169, 254, 0, 0], 16),  // link-local, cloud metadata
        ([172, 16, 0, 0], 12),   // RFC 1918
        ([192, 0, 0, 0], 24),    // IETF protocol assignments
        ([192, 0, 2, 0], 24),    // documentation
        ([192, 88, 99, 0], 24),  // 6to4 relay anycast
        ([192, 168, 0, 0], 16),  // RFC 1918
        ([198, 18, 0, 0], 15),   // benchmarking
        ([198, 51, 100, 0], 24), // documentation
        ([203, 0, 113, 0], 24),  // documentation
        ([224, 0, 0, 0], 4),     // multicast
        ([240, 0, 0, 0], 4),     // reserved, broadcast
    ];
    !BLOCKED.iter().any(|(net, bits)| in_v4(ip, *net, *bits))
}

/// D66: RFC 1918 (IPv4) and unique-local `fc00::/7` (IPv6) destinations — what a private
/// network uses. Nothing here is reachable without `PLATFORM_LAN_EGRESS=on` as well.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => private_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => private_v4(v4),
            None => v6.segments()[0] & 0xfe00 == 0xfc00,
        },
    }
}

fn private_v4(ip: Ipv4Addr) -> bool {
    in_v4(ip, [10, 0, 0, 0], 8) || in_v4(ip, [172, 16, 0, 0], 12) || in_v4(ip, [192, 168, 0, 0], 16)
}

/// Cloud metadata services that sit on an otherwise-permitted private address. The IPv4
/// implementations are link-local (`169.254.169.254`, `169.254.170.2`) and already refused;
/// AWS's IPv6 endpoint is unique-local (`fd00:ec2::254`) and must stay refused under D66.
fn is_metadata(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd00 && s[1] == 0x0ec2
        }
        IpAddr::V4(_) => false,
    }
}

/// D66: this container's own interface addresses, read once at platform startup, before any
/// worker can connect. Docker assigns the container's address before the gateway starts and
/// does not change it while the gateway runs.
pub fn local_addresses() -> Vec<IpAddr> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = list;
    while !cur.is_null() {
        let addr = unsafe { (*cur).ifa_addr };
        if !addr.is_null() {
            match unsafe { (*addr).sa_family } as i32 {
                libc::AF_INET => {
                    let sin = unsafe { &*(addr as *const libc::sockaddr_in) };
                    out.push(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                        sin.sin_addr.s_addr,
                    ))));
                }
                libc::AF_INET6 => {
                    let sin6 = unsafe { &*(addr as *const libc::sockaddr_in6) };
                    out.push(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr)));
                }
                _ => {}
            }
        }
        cur = unsafe { (*cur).ifa_next };
    }
    unsafe { libc::freeifaddrs(list) };
    out.sort_by_key(|ip| (ip.is_ipv6(), *ip));
    out.dedup();
    out
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Only global unicast 2000::/3 is public; that excludes ::1, ::, ULA fc00::/7,
    // link-local fe80::/10, multicast ff00::/8, NAT64 64:ff9b::/96 and IPv4-compatible forms.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    // Special ranges inside 2000::/3: IETF assignments incl. Teredo (2001::/23),
    // documentation (2001:db8::/32, 3fff::/20) and 6to4 (2002::/16), which embed IPv4.
    let special = (s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        || s[0] == 0x2002
        || (s[0] & 0xfff0) == 0x3ff0;
    !special
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
}

/// One worker's socket policy.
#[derive(Clone, Debug)]
pub struct Policy {
    /// The worker's one assigned loopback port.
    pub port: u16,
    /// Connects are brokered (on) or refused by the launcher's filter (off).
    pub egress: bool,
    /// D66: RFC 1918/ULA destinations are allowed too. Only ever consulted for a brokered
    /// connect, so LAN egress is subordinate to `egress` and never enables networking itself.
    pub lan: bool,
    /// D49: the worker's identity, taken as the broker thread's file-system identity.
    /// `None` only where the gateway cannot assign identities (in-process tests).
    pub identity: Option<u32>,
    /// D108: while true, TCP to the private mail relay's one loopback address is brokered —
    /// whatever `egress` says — and nothing else is widened. Shared with the app's runtime so
    /// switching host mail off takes effect on the running worker's next connect.
    pub relay: Option<Arc<AtomicBool>>,
}

impl Policy {
    fn relay_open(&self, dest: SocketAddr, proto: Proto) -> bool {
        proto == Proto::Tcp
            && canonical(dest.ip()) == IpAddr::V4(Ipv4Addr::LOCALHOST)
            && dest.port() == crate::mail::RELAY_PORT
            && self
                .relay
                .as_ref()
                .is_some_and(|f| f.load(Ordering::Acquire))
    }
}

/// D49 bind decision: TCP, IPv4 loopback, the worker's own port. Nothing else.
pub fn bind_allowed(proto: Proto, addr: SocketAddr, port: u16) -> bool {
    proto == Proto::Tcp && addr == SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// The broker's connect policy decision, made on the address the worker asked for — the
/// result of its own resolution, so a rebinding name cannot reach a destination the check
/// refused.
pub fn allowed(proto: Proto, dest: SocketAddr, net: &Net, lan: bool) -> bool {
    let ip = canonical(dest.ip());
    if dest.port() == DNS_PORT && net.resolvers.iter().any(|r| canonical(*r) == ip) {
        return true;
    }
    if proto != Proto::Tcp {
        return false;
    }
    if is_public(ip) {
        return true;
    }
    lan && is_private(ip)
        && !is_metadata(ip)
        && !net.local.iter().any(|local| canonical(*local) == ip)
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

/// Nameservers from a resolv.conf (what the worker's Go resolver will use).
pub fn parse_resolvers(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == "nameserver").then(|| w.next())?
        })
        .filter_map(|a| a.split('%').next()?.parse().ok())
        .collect()
}

pub fn system_resolvers() -> Vec<IpAddr> {
    std::fs::read_to_string("/etc/resolv.conf")
        .map(|t| parse_resolvers(&t))
        .unwrap_or_default()
}

/// A destination from a `sockaddr` copied out of the worker.
pub fn parse_sockaddr(raw: &[u8]) -> Option<SocketAddr> {
    let family = u16::from_ne_bytes(raw.get(0..2)?.try_into().ok()?) as i32;
    let port = u16::from_be_bytes(raw.get(2..4)?.try_into().ok()?);
    match family {
        libc::AF_INET if raw.len() >= 16 => {
            let ip: [u8; 4] = raw[4..8].try_into().ok()?;
            Some(SocketAddr::new(IpAddr::from(ip), port))
        }
        libc::AF_INET6 if raw.len() >= 28 => {
            let ip: [u8; 16] = raw[8..24].try_into().ok()?;
            Some(SocketAddr::new(IpAddr::from(ip), port))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------- seccomp user notification

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SeccompData {
    nr: i32,
    arch: u32,
    instruction_pointer: u64,
    args: [u64; 6],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Notif {
    id: u64,
    pid: u32,
    flags: u32,
    data: SeccompData,
}
#[repr(C)]
struct NotifResp {
    id: u64,
    val: i64,
    error: i32,
    flags: u32,
}
#[repr(C)]
struct NotifAddfd {
    id: u64,
    flags: u32,
    srcfd: u32,
    newfd: u32,
    newfd_flags: u32,
}
// <linux/seccomp.h>: _IOWR('!', 0..1, ...) and _IOW('!', 2..3, ...).
const NOTIF_RECV: libc::c_ulong = 0xc050_2100;
const NOTIF_SEND: libc::c_ulong = 0xc018_2101;
const NOTIF_ID_VALID: libc::c_ulong = 0x4008_2102;
const NOTIF_ADDFD: libc::c_ulong = 0x4018_2103;
const ADDFD_FLAG_SETFD: u32 = 1;

/// Receive the seccomp listener the launcher sends over its end of `sock` (fd 3).
pub fn receive_listener(sock: &UnixStream, wait: Duration) -> io::Result<OwnedFd> {
    sock.set_read_timeout(Some(wait))?;
    let mut byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut cbuf = [0u64; 8];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr().cast();
    msg.msg_controllen = std::mem::size_of_val(&cbuf);
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the launcher exited before handing over the egress broker",
        ));
    }
    let cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    if cmsg.is_null()
        || unsafe { (*cmsg).cmsg_level } != libc::SOL_SOCKET
        || unsafe { (*cmsg).cmsg_type } != libc::SCM_RIGHTS
    {
        return Err(io::Error::other("no seccomp listener in the handoff"));
    }
    let fd = unsafe { std::ptr::read_unaligned(libc::CMSG_DATA(cmsg) as *const RawFd) };
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Called with each refused destination; the caller rate-limits what it logs.
pub type OnBlock = Box<dyn Fn(Proto, Option<SocketAddr>) + Send>;

/// Lifecycle of one worker's broker thread (D39).
///
/// `Ready` is the positive signal the thread sends as soon as it is running and about to
/// poll the seccomp listener; `Failed` and `Finished` are both terminal exits. The caller
/// tells them apart from a normal worker exit by checking whether the worker is still
/// running: a broker that is gone while its worker lives is a failure (outbound fails
/// closed, the app is degraded), never a readiness signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokerState {
    Starting,
    Ready,
    Failed,
    Finished,
}

struct BrokerShared {
    state: StdMutex<(BrokerState, Option<String>)>,
    changed: Condvar,
    failure_reported: AtomicBool,
}
impl BrokerShared {
    fn new() -> BrokerShared {
        BrokerShared {
            state: StdMutex::new((BrokerState::Starting, None)),
            changed: Condvar::new(),
            failure_reported: AtomicBool::new(false),
        }
    }
    fn set(&self, state: BrokerState, reason: Option<String>) {
        *self.state.lock().expect("broker state") = (state, reason);
        self.changed.notify_all();
    }
}

/// Handle kept with the worker it brokers for (D39). Cheap to clone; the thread is not
/// joined through it — readiness is a polled signal with a caller-chosen deadline, so a
/// dead broker is observed, never waited on indefinitely.
#[derive(Clone)]
pub struct BrokerHandle {
    shared: Arc<BrokerShared>,
}
impl BrokerHandle {
    pub fn state(&self) -> BrokerState {
        self.shared.state.lock().expect("broker state").0
    }
    pub fn is_ready(&self) -> bool {
        self.state() == BrokerState::Ready
    }
    /// Why this broker is not serving connections, if it has exited. Reasons are fixed
    /// strings plus an OS error: never worker data, destinations or secrets.
    pub fn failure_reason(&self) -> Option<String> {
        let (state, reason) = self.shared.state.lock().expect("broker state").clone();
        match state {
            BrokerState::Failed => {
                Some(reason.unwrap_or_else(|| "the egress broker exited with an error".into()))
            }
            BrokerState::Finished => {
                Some("the egress broker thread exited while the worker is still running".into())
            }
            _ => None,
        }
    }
    /// Wait for the positive ready signal, bounded by `within`. Returns the failure reason
    /// instead of waiting when the broker has already exited.
    pub fn wait_ready(&self, within: Duration) -> Result<(), String> {
        let deadline = Instant::now() + within;
        let mut guard = self.shared.state.lock().expect("broker state");
        loop {
            match guard.0 {
                BrokerState::Ready => return Ok(()),
                BrokerState::Failed | BrokerState::Finished => {
                    let reason = guard.1.clone().unwrap_or_else(|| match guard.0 {
                        BrokerState::Failed => "the egress broker exited with an error".into(),
                        _ => "the egress broker exited before signaling readiness".into(),
                    });
                    return Err(reason);
                }
                BrokerState::Starting => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(format!(
                            "the egress broker did not signal readiness within {} ms",
                            within.as_millis()
                        ));
                    }
                    let (g, _) = self
                        .shared
                        .changed
                        .wait_timeout(guard, left)
                        .expect("broker state");
                    guard = g;
                }
            }
        }
    }
    /// True exactly once, for the caller that reports a post-readiness broker exit.
    pub fn take_failure_report(&self) -> bool {
        !self.shared.failure_reported.swap(true, Ordering::AcqRel)
    }
    #[cfg(test)]
    pub(crate) fn synthetic(state: BrokerState, reason: Option<String>) -> BrokerHandle {
        let shared = Arc::new(BrokerShared::new());
        shared.set(state, reason);
        BrokerHandle { shared }
    }
}

/// Run the broker for one worker on its own thread until the worker is gone (the listener
/// reports hang-up once no process uses the filter). The returned handle signals readiness
/// once the thread is polling; failing to spawn the thread is an error, so startup can
/// fail closed instead of running a worker whose connects nobody brokers.
pub fn spawn_broker(
    app: String,
    listener: OwnedFd,
    policy: Policy,
    net: Arc<Net>,
    on_block: OnBlock,
) -> io::Result<BrokerHandle> {
    let shared = Arc::new(BrokerShared::new());
    let thread_shared = shared.clone();
    std::thread::Builder::new()
        .name(format!("sockets-{app}"))
        .spawn(move || {
            // D49: this thread only. Without it the worker's /proc entries are unreadable
            // and every call would be refused, so a failure here fails the start closed.
            if let Some(id) = policy.identity
                && let Err(e) = crate::isolation::assume_fs_identity(id)
            {
                thread_shared.set(BrokerState::Failed, Some(e.to_string()));
                return;
            }
            broker_loop(listener, thread_shared, policy, &net, &on_block)
        })?;
    Ok(BrokerHandle { shared })
}

enum BrokerExit {
    /// The listener reported hang-up: no process uses the filter any more.
    Gone,
    Failed(String),
}

fn broker_loop(
    listener: OwnedFd,
    shared: Arc<BrokerShared>,
    policy: Policy,
    net: &Net,
    on_block: &OnBlock,
) {
    // Positive readiness: this thread is alive and about to poll the listener (D39).
    shared.set(BrokerState::Ready, None);
    let fd = listener.as_raw_fd();
    let exit = loop {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, 1000) };
        if r < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break BrokerExit::Failed(format!("polling the seccomp listener failed ({e})"));
        }
        if pfd.revents & libc::POLLIN != 0 {
            let mut req = Notif::default();
            if unsafe { libc::ioctl(fd, NOTIF_RECV, &mut req) } < 0 {
                let e = io::Error::last_os_error();
                match e.raw_os_error() {
                    // The caller was interrupted or exited before we read it.
                    Some(libc::ENOENT) | Some(libc::EINTR) => continue,
                    Some(_) => {
                        break BrokerExit::Failed(format!(
                            "receiving a connect notification failed ({e})"
                        ));
                    }
                    None => continue,
                }
            }
            handle(fd, &req, &policy, net, on_block);
            continue;
        }
        if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            break BrokerExit::Gone;
        }
    };
    // Dropping the listener is what fails later connects closed (D35/D39).
    match exit {
        BrokerExit::Gone => shared.set(BrokerState::Finished, None),
        BrokerExit::Failed(reason) => shared.set(BrokerState::Failed, Some(reason)),
    }
}

fn respond(listener: RawFd, id: u64, error: i32) {
    let mut resp = NotifResp {
        id,
        val: 0,
        error: -error,
        flags: 0,
    };
    // ENOENT: the worker went away or the call was interrupted; nothing to answer.
    unsafe { libc::ioctl(listener, NOTIF_SEND, &mut resp) };
}

fn still_valid(listener: RawFd, id: u64) -> bool {
    let mut id = id;
    unsafe { libc::ioctl(listener, NOTIF_ID_VALID, &mut id) == 0 }
}

/// What the broker learns about the caller's socket before deciding.
struct Caller {
    dest: Option<SocketAddr>,
    proto: Option<Proto>,
    flags: i32,
}

fn inspect(req: &Notif) -> Caller {
    let pid = req.pid;
    let fd = req.data.args[0] as i32;
    let len = (req.data.args[2] as usize).min(128);
    let mut raw = vec![0u8; len];
    let dest = std::fs::File::open(format!("/proc/{pid}/mem"))
        .ok()
        .and_then(|f| {
            use std::os::unix::fs::FileExt;
            f.read_exact_at(&mut raw, req.data.args[1]).ok()
        })
        .and_then(|_| parse_sockaddr(&raw));
    let proto = socket_proto(pid, fd);
    let flags = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}"))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .and_then(|v| i32::from_str_radix(v.trim(), 8).ok())
        })
        .unwrap_or(libc::O_NONBLOCK);
    Caller { dest, proto, flags }
}

/// `TCP`/`TCPv6`/`UDP`/`UDPv6` from the socket's `system.sockprotoname` attribute.
fn socket_proto(pid: u32, fd: i32) -> Option<Proto> {
    let path = CString::new(format!("/proc/{pid}/fd/{fd}")).ok()?;
    let name = CString::new("system.sockprotoname").ok()?;
    let mut buf = [0u8; 32];
    let n = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if n <= 0 {
        return None;
    }
    let v = std::str::from_utf8(&buf[..n as usize])
        .ok()?
        .trim_end_matches('\0');
    match v {
        "TCP" | "TCPv6" => Some(Proto::Tcp),
        "UDP" | "UDPv6" => Some(Proto::Udp),
        _ => None,
    }
}

fn handle(listener: RawFd, req: &Notif, policy: &Policy, net: &Net, on_block: &OnBlock) {
    let nr = req.data.nr as libc::c_long;
    let is_bind = nr == libc::SYS_bind;
    if !is_bind && nr != libc::SYS_connect {
        respond(listener, req.id, libc::EPERM);
        return;
    }
    let caller = inspect(req);
    // The reads above went through /proc/<pid>: only trust them if the request is still live
    // (the PID cannot have been reused while the notification is pending).
    if !still_valid(listener, req.id) {
        return;
    }
    if is_bind {
        // Go probes IPv6 support with binds to port 0; those are refused like any other
        // address (as Landlock refused them), and Go falls back to IPv4.
        match (caller.dest, caller.proto) {
            (Some(addr), Some(proto)) if bind_allowed(proto, addr, policy.port) => {
                match bind_own(addr, caller.flags & libc::O_NONBLOCK != 0) {
                    Ok(sock) => {
                        inject(listener, req, sock, caller.flags, 0);
                    }
                    Err(errno) => respond(listener, req.id, errno),
                }
            }
            _ => respond(listener, req.id, libc::EACCES),
        }
        return;
    }
    // D108: the one private relay, for an app that opted in to host mail. Checked on the
    // address the worker asked for, before the general policy, and only this address.
    if let (Some(dest), Some(proto)) = (caller.dest, caller.proto)
        && policy.relay_open(dest, proto)
    {
        match connect_own(proto, dest, caller.flags & libc::O_NONBLOCK != 0) {
            Ok((sock, error)) => {
                inject(listener, req, sock, caller.flags, error);
            }
            Err(errno) => respond(listener, req.id, errno),
        }
        return;
    }
    // With egress off every connect is refused, as the launcher's filter did before the
    // channel existed (D49); nothing is reported, there was never anything to report.
    if !policy.egress {
        respond(listener, req.id, libc::EACCES);
        return;
    }
    let (Some(dest), Some(proto)) = (caller.dest, caller.proto) else {
        on_block(caller.proto.unwrap_or(Proto::Tcp), caller.dest);
        respond(listener, req.id, libc::EACCES);
        return;
    };
    if !allowed(proto, dest, net, policy.lan) {
        on_block(proto, Some(dest));
        respond(listener, req.id, libc::EACCES);
        return;
    }
    match connect_own(proto, dest, caller.flags & libc::O_NONBLOCK != 0) {
        Ok((sock, error)) => {
            inject(listener, req, sock, caller.flags, error);
        }
        Err(errno) => respond(listener, req.id, errno),
    }
}

/// Replace the worker's descriptor with our socket, then answer the call. False when the
/// worker went away first.
fn inject(listener: RawFd, req: &Notif, sock: OwnedFd, flags: i32, error: i32) -> bool {
    let mut add = NotifAddfd {
        id: req.id,
        flags: ADDFD_FLAG_SETFD,
        srcfd: sock.as_raw_fd() as u32,
        newfd: req.data.args[0] as u32,
        newfd_flags: (flags & libc::O_CLOEXEC) as u32,
    };
    if unsafe { libc::ioctl(listener, NOTIF_ADDFD, &mut add) } < 0 {
        return false; // the worker went away
    }
    drop(sock); // the worker holds its own reference now
    respond(listener, req.id, error);
    true
}

/// D49: our own TCP socket bound to the checked loopback address, ready for the worker's
/// `listen(2)`. `SO_REUSEADDR` as Go sets it on listeners, so a restart is not held up by
/// connections in TIME_WAIT.
fn bind_own(addr: SocketAddr, nonblocking: bool) -> Result<OwnedFd, i32> {
    let mut ty = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    if nonblocking {
        ty |= libc::SOCK_NONBLOCK;
    }
    let fd = unsafe { libc::socket(libc::AF_INET, ty, 0) };
    if fd < 0 {
        return Err(errno());
    }
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };
    let one: libc::c_int = 1;
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&one as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    let (storage, len) = sockaddr(addr);
    if unsafe { libc::bind(fd, (&storage as *const libc::sockaddr_storage).cast(), len) } != 0 {
        return Err(errno());
    }
    Ok(sock)
}

/// Open our own socket to `dest`. Non-blocking callers get it mid-connect (`EINPROGRESS`), as
/// their own connect would have; blocking callers get it connected (or the error).
fn connect_own(proto: Proto, dest: SocketAddr, nonblocking: bool) -> Result<(OwnedFd, i32), i32> {
    let (family, ty) = (
        if dest.is_ipv4() {
            libc::AF_INET
        } else {
            libc::AF_INET6
        },
        match proto {
            Proto::Tcp => libc::SOCK_STREAM,
            Proto::Udp => libc::SOCK_DGRAM,
        },
    );
    let fd = unsafe { libc::socket(family, ty | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK, 0) };
    if fd < 0 {
        return Err(errno());
    }
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };
    let (storage, len) = sockaddr(dest);
    let rc = unsafe { libc::connect(fd, (&storage as *const libc::sockaddr_storage).cast(), len) };
    let mut error = if rc == 0 { 0 } else { errno() };
    if error != 0 && error != libc::EINPROGRESS {
        return Err(error);
    }
    if !nonblocking {
        if error == libc::EINPROGRESS {
            error = wait_connected(fd);
        }
        unsafe {
            let fl = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, fl & !libc::O_NONBLOCK);
        }
        if error != 0 {
            return Err(error);
        }
    }
    Ok((sock, error))
}

fn wait_connected(fd: RawFd) -> i32 {
    let deadline = Instant::now() + BLOCKING_CONNECT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return libc::ETIMEDOUT;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let r = unsafe { libc::poll(&mut pfd, 1, left.as_millis() as i32) };
        if r < 0 && errno() == libc::EINTR {
            continue;
        }
        if r <= 0 {
            return libc::ETIMEDOUT;
        }
        let mut err: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&mut err as *mut libc::c_int).cast(),
                &mut len,
            )
        };
        return err;
    }
}

fn sockaddr(dest: SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    match dest {
        SocketAddr::V4(a) => {
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: a.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(a.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            unsafe { std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin) };
            (
                storage,
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        }
        SocketAddr::V6(a) => {
            // Flow label and scope are not copied: no scoped (link-local) address is allowed.
            let sin6 = libc::sockaddr_in6 {
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: a.port().to_be(),
                sin6_flowinfo: 0,
                sin6_addr: libc::in6_addr {
                    s6_addr: a.ip().octets(),
                },
                sin6_scope_id: 0,
            };
            unsafe { std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin6) };
            (
                storage,
                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
            )
        }
    }
}

fn errno() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

/// Ensure the launcher's end of the handoff socket is fd 3 in the child (pre-exec, async-signal
/// safe: only dup2/fcntl).
pub fn install_fd3(theirs: RawFd) -> io::Result<()> {
    unsafe {
        if theirs == 3 {
            let fl = libc::fcntl(3, libc::F_GETFD);
            if fl < 0 || libc::fcntl(3, libc::F_SETFD, fl & !libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
        } else if libc::dup2(theirs, 3) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The CA bundle path the launcher grants when egress is on (D35).
pub fn ca_bundle_present() -> bool {
    Path::new("/etc/ssl/certs/ca-certificates.crt").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            port: 20000,
            egress: true,
            lan: false,
            identity: None,
            relay: None,
        }
    }

    // D108: the relay address opens only while the app's flag is on, only for TCP, and
    // only that one loopback address and port, whatever the egress setting says.
    #[test]
    fn the_private_relay_is_the_only_loopback_destination_and_follows_its_flag() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut p = Policy {
            egress: false,
            relay: Some(flag.clone()),
            ..policy()
        };
        let relay: SocketAddr = format!("127.0.0.1:{}", crate::mail::RELAY_PORT)
            .parse()
            .unwrap();
        assert!(!p.relay_open(relay, Proto::Tcp));
        flag.store(true, Ordering::Release);
        assert!(p.relay_open(relay, Proto::Tcp));
        assert!(!p.relay_open(relay, Proto::Udp));
        assert!(!p.relay_open("127.0.0.1:2526".parse().unwrap(), Proto::Tcp));
        assert!(!p.relay_open("127.0.0.2:2525".parse().unwrap(), Proto::Tcp));
        assert!(!p.relay_open("[::1]:2525".parse().unwrap(), Proto::Tcp));
        assert!(!p.relay_open("10.0.0.1:2525".parse().unwrap(), Proto::Tcp));
        p.relay = None;
        assert!(!p.relay_open(relay, Proto::Tcp));
    }

    fn net(resolvers: &[&str], local: &[&str]) -> Net {
        Net {
            resolvers: resolvers.iter().map(|r| ip(r)).collect(),
            local: local.iter().map(|l| ip(l)).collect(),
        }
    }

    #[test]
    fn binds_are_allowed_only_on_the_workers_own_loopback_port() {
        let at = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert!(bind_allowed(Proto::Tcp, at("127.0.0.1:20005"), 20005));
        for (proto, addr) in [
            (Proto::Tcp, "127.0.0.1:20006"), // another app's port
            (Proto::Tcp, "0.0.0.0:20005"),   // every interface
            (Proto::Tcp, "127.0.0.2:20005"), // another loopback address
            (Proto::Tcp, "[::1]:20005"),     // IPv6 loopback
            (Proto::Tcp, "[::ffff:127.0.0.1]:20005"),
            (Proto::Tcp, "127.0.0.1:0"),     // Go's IPv6/ephemeral probe
            (Proto::Udp, "127.0.0.1:20005"), // UDP
        ] {
            assert!(!bind_allowed(proto, at(addr), 20005), "{addr}");
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_public_unicast_is_public() {
        for blocked in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.100.100.200",
            "127.0.0.1",
            "127.255.0.9",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.170",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.251",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
            "64:ff9b::a00:1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "2001::1",
            "2001:db8::1",
            "2002:a00:1::1",
            "3fff::1",
            "100::1",
        ] {
            assert!(!is_public(ip(blocked)), "{blocked} must be blocked");
        }
        for public in [
            "1.1.1.1",
            "8.8.4.4",
            "44.0.0.1",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.167.255.255",
            "198.17.255.255",
            "198.20.0.1",
            "223.255.255.254",
            "2606:4700::1111",
            "2a00:1450::1",
            "2001:4860:4860::8888",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(ip(public)), "{public} must be public");
        }
    }

    #[test]
    fn dns_is_reachable_only_on_the_configured_resolvers_and_port_53() {
        let resolvers = parse_resolvers(
            "# docker\nsearch example.test\nnameserver 127.0.0.11\nnameserver fe80::1%eth0\noptions ndots:0\n",
        );
        assert_eq!(resolvers, vec![ip("127.0.0.11"), ip("fe80::1")]);
        // D66: the resolver exception is unchanged and independent of LAN egress.
        let ctx = Net {
            resolvers,
            local: Vec::new(),
        };
        let at = |s: &str, p| SocketAddr::new(ip(s), p);
        assert!(allowed(Proto::Udp, at("127.0.0.11", 53), &ctx, false));
        assert!(allowed(Proto::Tcp, at("127.0.0.11", 53), &ctx, false));
        assert!(allowed(
            Proto::Udp,
            at("::ffff:127.0.0.11", 53),
            &ctx,
            false
        ));
        assert!(!allowed(Proto::Tcp, at("127.0.0.11", 80), &ctx, false));
        assert!(!allowed(Proto::Udp, at("127.0.0.1", 53), &ctx, false));
        // UDP is DNS only, even to a public address; TCP may reach any public port.
        assert!(!allowed(Proto::Udp, at("1.1.1.1", 443), &ctx, false));
        assert!(allowed(Proto::Tcp, at("1.1.1.1", 443), &ctx, false));
        assert!(allowed(Proto::Tcp, at("2606:4700::1111", 25), &ctx, false));
        let empty = net(&[], &[]);
        assert!(!allowed(Proto::Tcp, at("10.0.0.1", 443), &empty, false));
    }

    #[test]
    fn lan_egress_only_widens_egress_to_private_destinations() {
        let net = net(&[], &["172.17.0.2", "fe80::1", "fd00:ec2::254"]);
        let at = |s: &str, p| SocketAddr::new(ip(s), p);
        // Off (or egress off): private destinations stay refused, exactly as before D66.
        for off in [
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "fd00::1",
            "::ffff:10.0.0.5",
            "::ffff:192.168.0.10",
        ] {
            assert!(!allowed(Proto::Tcp, at(off, 443), &net, false), "{off}");
        }
        // On (egress on, LAN on): RFC 1918 and ULA are allowed on any TCP port, IPv4-mapped
        // forms included.
        for on in [
            "10.1.2.3",
            "10.255.255.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "fd00::1",
            "fc00:1234::5",
            "::ffff:10.0.0.5",
            "::ffff:192.168.0.10",
        ] {
            assert!(allowed(Proto::Tcp, at(on, 443), &net, true), "{on}");
            assert!(allowed(Proto::Tcp, at(on, 22), &net, true), "{on} port 22");
        }
        // LAN egress adds no socket types: UDP stays DNS only.
        assert!(!allowed(Proto::Udp, at("10.0.0.5", 443), &net, true));
        assert!(!allowed(Proto::Udp, at("192.168.0.1", 53), &net, true));
        // Neither does it widen what counts as private: loopback, CGNAT, link-local, the
        // metadata service, documentation, multicast and reserved ranges stay refused.
        for refused in [
            "127.0.0.1",
            "127.0.0.11",
            "::1",
            "::ffff:127.0.0.1",
            "100.64.0.1",
            "100.100.100.200",
            "169.254.169.254",
            "169.254.170.2",
            "fe80::1",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "192.0.0.192",
            "192.0.2.1",
            "198.18.0.1",
            "203.0.113.9",
            "224.0.0.1",
            "240.0.0.1",
            "0.0.0.0",
            "::",
            "ff02::1",
        ] {
            assert!(
                !allowed(Proto::Tcp, at(refused, 443), &net, true),
                "{refused}"
            );
        }
        // This container's own addresses are never LAN destinations: the platform's
        // listeners live there (management API, proxy, worker ports).
        for own in ["172.17.0.2", "fd00:ec2::254"] {
            assert!(!allowed(Proto::Tcp, at(own, 8081), &net, true), "{own}");
        }
        // Its public addresses keep the existing D35 behaviour.
        assert!(allowed(Proto::Tcp, at("44.0.0.1", 443), &net, true));
    }

    #[test]
    fn the_containers_own_addresses_are_collected_and_include_loopback() {
        let local = local_addresses();
        assert!(
            !local.is_empty(),
            "a container always has at least loopback"
        );
        assert!(local.contains(&ip("127.0.0.1")) || local.contains(&ip("::1")));
        let mut sorted = local.clone();
        sorted.sort_by_key(|a| (a.is_ipv6(), *a));
        sorted.dedup();
        assert_eq!(sorted, local, "sorted and de-duplicated");
    }

    #[test]
    fn sockaddrs_parse_like_the_kernel_lays_them_out() {
        let (s, len) = sockaddr("1.2.3.4:443".parse().unwrap());
        let raw = unsafe {
            std::slice::from_raw_parts(
                (&s as *const libc::sockaddr_storage).cast::<u8>(),
                len as usize,
            )
        };
        assert_eq!(parse_sockaddr(raw), Some("1.2.3.4:443".parse().unwrap()));
        let (s, len) = sockaddr("[2606:4700::1111]:53".parse().unwrap());
        let raw = unsafe {
            std::slice::from_raw_parts(
                (&s as *const libc::sockaddr_storage).cast::<u8>(),
                len as usize,
            )
        };
        assert_eq!(
            parse_sockaddr(raw),
            Some("[2606:4700::1111]:53".parse().unwrap())
        );
        assert_eq!(parse_sockaddr(&raw[..20]), None, "short IPv6 sockaddr");
        assert_eq!(parse_sockaddr(&[1, 0, 0, 0]), None, "AF_UNIX");
        assert_eq!(parse_sockaddr(&[]), None);
    }

    #[test]
    fn ioctl_numbers_match_the_kernel_header() {
        // _IOC(dir, '!', nr, size) with the struct sizes of <linux/seccomp.h>.
        let ioc = |dir: u64, nr: u64, size: usize| {
            ((dir << 30) | ((size as u64) << 16) | (0x21 << 8) | nr) as libc::c_ulong
        };
        assert_eq!(std::mem::size_of::<Notif>(), 80);
        assert_eq!(std::mem::size_of::<NotifResp>(), 24);
        assert_eq!(std::mem::size_of::<NotifAddfd>(), 24);
        assert_eq!(NOTIF_RECV, ioc(3, 0, 80));
        assert_eq!(NOTIF_SEND, ioc(3, 1, 24));
        assert_eq!(NOTIF_ID_VALID, ioc(1, 2, 8));
        assert_eq!(NOTIF_ADDFD, ioc(1, 3, 24));
    }

    #[test]
    fn the_brokers_own_socket_completes_a_real_connect() {
        // The injected socket is the broker's own: prove the machinery really connects, so a
        // permitted destination (public, DNS or, with LAN egress, private) is reachable.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sock, error) = connect_own(Proto::Tcp, addr, false).unwrap();
        assert_eq!(error, 0);
        assert!(
            listener.accept().is_ok(),
            "the broker's socket really connected"
        );
        assert!(sock.as_raw_fd() >= 0);
    }

    fn wait_failure(handle: &BrokerHandle) -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(reason) = handle.failure_reason() {
                return reason;
            }
            assert!(Instant::now() < deadline, "broker thread did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_spawned_broker_signals_ready_and_then_reports_its_exit() {
        // A socketpair stands in for the seccomp listener: the thread polls it exactly as
        // it would poll the real listener, and closing the peer ends the thread.
        let (listener, peer) = UnixStream::pair().unwrap();
        let handle = spawn_broker(
            "synthetic".into(),
            listener.into(),
            policy(),
            Arc::new(Net {
                resolvers: Vec::new(),
                local: Vec::new(),
            }),
            Box::new(|_, _| {}),
        )
        .unwrap();
        handle.wait_ready(Duration::from_secs(2)).unwrap();
        assert!(handle.is_ready());
        assert_eq!(handle.failure_reason(), None);
        drop(peer);
        let reason = wait_failure(&handle);
        assert!(!reason.is_empty(), "exit carries a reason: {reason}");
        assert!(!handle.is_ready());
        assert!(handle.take_failure_report(), "reported once");
        assert!(!handle.take_failure_report(), "and not again");
    }

    #[test]
    fn a_broker_without_a_positive_signal_never_looks_ready() {
        let starting = BrokerHandle::synthetic(BrokerState::Starting, None);
        let err = starting.wait_ready(Duration::from_millis(30)).unwrap_err();
        assert!(err.contains("did not signal readiness"), "{err}");
        let failed =
            BrokerHandle::synthetic(BrokerState::Failed, Some("synthetic broker failure".into()));
        let err = failed.wait_ready(Duration::from_secs(1)).unwrap_err();
        assert_eq!(err, "synthetic broker failure");
        // A listener that is not a seccomp listener fails the thread when it first
        // polls it. The thread signals Ready before that first poll (D39: running
        // and about to poll), so a wait_ready racing the thread can legitimately
        // observe the transient Ready before the failure is recorded. Synchronise
        // on the recorded failure instead: from that terminal state the broker
        // must never look ready and wait_ready must refuse with the reason.
        let handle = spawn_broker(
            "synthetic".into(),
            std::fs::File::open("/dev/null").unwrap().into(),
            policy(),
            Arc::new(Net {
                resolvers: Vec::new(),
                local: Vec::new(),
            }),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let reason = wait_failure(&handle);
        assert!(!reason.is_empty(), "exit carries a reason: {reason}");
        let err = handle.wait_ready(Duration::from_secs(2)).unwrap_err();
        assert!(!err.is_empty(), "{err}");
        assert!(!handle.is_ready());
        assert!(handle.failure_reason().is_some());
    }
}
