/* Worker launcher: per-app identity check + seccomp (+ optional Landlock ABI >= 6), then exec
 * of stock PocketBase. Ported from the PB1 spike launcher (docs/porting-plan.md). The trusted
 * gateway is the only caller; it passes already-validated absolute paths. No app-controlled
 * argument reaches this program. Every setup failure exits 125 and nothing runs: there is no
 * unrestricted fallback.
 *
 *   launcher --abi          (prints the Landlock ABI, 0 when Landlock is unavailable)
 *   launcher serve     BINARY RELEASE_DIR DATA_DIR TMP_DIR PORT HOOKS_DIR EGRESS MEMORY LANDLOCK PUBLIC_URL
 *                      < NAME=VALUE\0...   (I8; D35-D37, D49)
 *   launcher provision BINARY DATA_DIR TMP_DIR HOOKS_DIR MIGRATIONS_DIR LANDLOCK  (D6: no TCP)
 *   launcher native-log GATEWAY DATA_DIR LANDLOCK QUERY   (D82: execs `GATEWAY native-log-read DATA_DIR QUERY`)
 *   launcher extension     WORKER JOB_DIR MEMORY CPU_SECONDS LANDLOCK   (D95: one extension call; stdin/stdout/stderr only)
 *
 * D49: the gateway starts this program already switched to the app's own uid/gid (one
 * persistent pair per app, no supplementary groups). The launcher refuses to run unless that
 * identity is exactly an app identity (real = effective = saved, uid = gid, inside the app
 * range, never root or the gateway) with every capability set empty; no_new_privs then keeps
 * it that way. Filesystem isolation is ordinary ownership and modes on ./data; LANDLOCK `on`
 * adds the Landlock policy below as a second layer (`off` when the gateway's isolation mode
 * does not use it). Network isolation never depends on Landlock: in serve mode bind(2) and
 * connect(2) are seccomp user notifications decided by the gateway's broker
 * over fd 3, which binds or connects its own socket to a checked address; with EGRESS `off`
 * only the private extension channel is available. Provision mode refuses bind, listen and connect.
 *
 * D43: the gateway forwards the resolved client address of each request in the Remote-Address
 * header. Stock PocketBase is told to read exactly that header by the image-owned provisioning
 * hook (launcher/provision/pb_hooks/client_address.pb.js), which is outside the platform's
 * settings interface. The launcher only confirms the channel is the one the platform pinned:
 * an inherited PB_TRUSTED_PROXY_HEADERS with any other value, or the gateway's
 * PB_CLIENT_ADDRESS with any value other than the header name, exits 125 and no worker runs.
 *
 * D82: native-log mode runs the gateway binary's `native-log-read` child as the app's identity,
 * so the -wal/-shm side files that opening a WAL database creates are the app's own, never the
 * gateway's (which also holds DAC_OVERRIDE). It has the worker's hardening and Landlock policy
 * (pb_data plus the loader's libraries only) and no TCP.
 *
 * D95: extension mode runs one bundled extension worker for one call as an extension identity (a separate
 * range from every app, never an app's uid or gid): no capabilities, no network of any kind
 * (socket(2) itself is refused), no file data written (RLIMIT_FSIZE 0), a bounded address space,
 * CPU time, descriptors and processes, an empty environment, and only the three inherited
 * standard streams. The job directory is its working directory and the only place it may
 * name besides the worker's own directory and the system libraries. LANDLOCK `on` adds the
 * Landlock policy as a second layer; with `off` the identity separation, ownership and modes
 * of ./data and the seccomp filter are the boundary (the same as the app workers, D49).
 *
 * MEMORY is 0 (unlimited) or bytes (D37): RLIMIT_DATA backstop plus a GOMEMLIMIT target.
 *
 * D72: serve also publishes PUBLIC_URL_ENV (the build-time name, `gateway names`) as the app's primary
 * public URL, from the PUBLIC_URL argument: "" publishes nothing (fail closed); otherwise it must be
 * https://<lowercase host>, no port, path or userinfo, or the launcher exits 125. The name is refused
 * from the variable block (allowed_name), so it can only come from that argument.
 *
 * D99: serve also publishes PLATFORM_APP_WORKSPACE_DIR, the app's persistent workspace inside its data directory.
 *
 * D44: serve publishes PLATFORM_APP_PUBLIC_DIR, PLATFORM_APP_RELEASE_DIR, PLATFORM_APP_DATA_DIR and
 * PLATFORM_APP_HOOKS_DIR (the --publicDir, release, --dir and --hooksDir values). Provision runs
 * only the image-owned hook, never app hooks, and publishes none.
 */
#define _GNU_SOURCE
#ifndef PUBLIC_URL_ENV
#error "build with -DPUBLIC_URL_ENV=\"<name>\" (the gateway's `names` output, PUBLIC_URL_ENV)"
#endif
#include <errno.h>
#include <fcntl.h>
#include <linux/sched.h>
#include <netinet/in.h>
#include <seccomp.h>
#include <stdint.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <grp.h>
#include <linux/capability.h>
#include <sys/uio.h>
#include <unistd.h>

#define BIT(n) (UINT64_C(1) << (n))
#define EXEC BIT(0)
#define WRITE BIT(1)
#define READ BIT(2)
#define READDIR BIT(3)
#define REMOVE_DIR BIT(4)
#define REMOVE_FILE BIT(5)
#define MAKE_DIR BIT(7)
#define MAKE_REG BIT(8)
#define REFER BIT(13)
#define TRUNC BIT(14)
#define FS_ALL ((BIT(16))-1)
#define FS_RW (WRITE|READ|READDIR|REMOVE_DIR|REMOVE_FILE|MAKE_DIR|MAKE_REG|REFER|TRUNC)
#define NET_BIND BIT(0)
#define NET_CONNECT BIT(1)
struct ruleset { uint64_t fs, net, scope; };
struct path_rule { uint64_t access; int32_t fd; } __attribute__((packed));
struct port_rule { uint64_t access, port; };

static void die(const char *msg) { perror(msg); exit(125); }
static void rule(int fd, const char *path, uint64_t rights) {
    int p = open(path, O_PATH|O_CLOEXEC|O_NOFOLLOW);
    if (p < 0) die(path);
    struct path_rule r = {rights,p};
    if (syscall(SYS_landlock_add_rule,fd,1,&r,0) < 0) die("landlock path rule");
    close(p);
}
static void check(int rc, const char *what) {
    if (rc < 0) { errno = -rc; die(what); }
}
static void deny(scmp_filter_ctx ctx, const char *name, uint32_t action) {
    int nr = seccomp_syscall_resolve_name(name);
    if (nr != __NR_SCMP_ERROR)
        check(seccomp_rule_add(ctx,action,nr,0),name);
}
/* mode: 0 provision (no TCP at all), 1 serve egress off, 2 serve egress on, 3 extension (no sockets). */
static void filter(int mode) {
    int egress = mode == 2;
    scmp_filter_ctx ctx = seccomp_init(SCMP_ACT_ALLOW);
    if (!ctx) die("seccomp_init");
    uint32_t no = SCMP_ACT_ERRNO(EPERM), refused = SCMP_ACT_ERRNO(EACCES);
    const char *names[] = {
        "fork","vfork","unshare","setns","ptrace","process_vm_readv","process_vm_writev",
        "pidfd_getfd","pidfd_open","pidfd_send_signal","socketpair","io_uring_setup",
        "io_uring_enter","io_uring_register","bpf","perf_event_open","userfaultfd",
        "mount","umount2","pivot_root","open_by_handle_at","name_to_handle_at",
        "fsopen","fsconfig","fsmount","move_mount","open_tree","mount_setattr",
        "chmod","fchmod","fchmodat","fchmodat2","chown","fchown","lchown","fchownat",
        "utime","utimes","futimesat","utimensat","setxattr","lsetxattr","fsetxattr",
        "removexattr","lremovexattr","fremovexattr","setpriority","sched_setaffinity",
        "sched_setscheduler","sched_setparam","sched_setattr","ioprio_set","execveat",
        "keyctl","add_key","request_key","link","linkat","symlink","symlinkat",
        "shmget","shmat","shmdt","shmctl","msgget","msgsnd","msgrcv","msgctl",
        "semget","semop","semtimedop","semctl","mq_open","mq_unlink","mq_timedsend","mq_timedreceive",
        /* D49: identity is fixed by the gateway; nothing in a worker may change it. */
        "setuid","setgid","setreuid","setregid","setresuid","setresgid","setfsuid","setfsgid",
        "setgroups","capset","chroot","quotactl","acct","swapon","swapoff","reboot",
        "sethostname","setdomainname","init_module","finit_module","delete_module","kexec_load",
        "kexec_file_load","iopl","ioperm","mknod","mknodat","fanotify_init",
        /* Only connect(2) may name a destination (brokered or refused): never sendto with an
         * address (also TCP Fast Open), sendmsg or sendmmsg. */
        "sendmsg","sendmmsg"
    };
    for (size_t i=0;i<sizeof(names)/sizeof(names[0]);i++) deny(ctx,names[i],no);
    deny(ctx,"clone3",SCMP_ACT_ERRNO(ENOSYS)); /* Go may fall back to clone */
    check(seccomp_rule_add(ctx,no,SCMP_SYS(clone),1,
        SCMP_A0(SCMP_CMP_MASKED_EQ,CLONE_THREAD,0)),"clone without threads");
    unsigned long namespaces[] = {CLONE_NEWNS,CLONE_NEWUTS,CLONE_NEWIPC,CLONE_NEWUSER,CLONE_NEWPID,CLONE_NEWNET,CLONE_NEWCGROUP};
    for(size_t i=0;i<sizeof(namespaces)/sizeof(namespaces[0]);i++)
        check(seccomp_rule_add(ctx,no,SCMP_SYS(clone),1,
            SCMP_A0(SCMP_CMP_MASKED_EQ,namespaces[i],namespaces[i])),"clone namespace");
    /* Permit only IPv4/IPv6 TCP stream sockets, no UDP or AF_UNIX. */
    check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A0(SCMP_CMP_LT,AF_INET)),"socket family");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A0(SCMP_CMP_GT,AF_INET6)),"socket family");
    for (unsigned f=AF_INET+1;f<AF_INET6;f++)
        check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A0(SCMP_CMP_EQ,f)),"socket family");
    /* D35: with egress on, UDP is allowed for DNS only; its connect is brokered like TCP. */
    for (unsigned t=0;t<16;t++) if(t!=SOCK_STREAM && !(egress && t==SOCK_DGRAM))
        check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A1(SCMP_CMP_MASKED_EQ,15,t)),"socket type");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(sendto),1,SCMP_A4(SCMP_CMP_NE,0)),"sendto address");
    for (unsigned p=1;p<IPPROTO_TCP;p++)
        check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A2(SCMP_CMP_EQ,p)),"socket protocol");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A2(SCMP_CMP_GT,IPPROTO_TCP)),"socket protocol");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(prlimit64),1,SCMP_A0(SCMP_CMP_NE,0)),"other process rlimits");
    /* D49/D95: the broker decides serve-mode bind and connect (see broker_setup).
     * Provision and extension workers cannot connect. */
    if (mode != 2 && mode != 1) deny(ctx,"connect",refused);
    if (mode == 0 || mode == 3) { deny(ctx,"bind",refused); deny(ctx,"listen",refused); }
    /* D95: an extension worker needs no socket of any family: it reads stdin and writes stdout. */
    if (mode == 3) {
        const char *net[] = {"socket","accept","accept4","sendto","recvfrom","recvmsg","recvmmsg","shutdown","getsockname","getpeername"};
        for (size_t i=0;i<sizeof(net)/sizeof(net[0]);i++) deny(ctx,net[i],refused);
    }
    check(seccomp_load(ctx),"seccomp_load");
    seccomp_release(ctx);
}
/* D95: the private extension channel's address; src/extensions/mod.rs holds the same value (checked there). */
#define EXTENSION_CHANNEL_URL "http://127.255.255.254"
#ifndef REQUIRED_ABI
#define REQUIRED_ABI 6
#endif
#define MAX_ARG 4096
#define PB_SETTINGS_KEY "PLATFORM_INTERNAL_PB_SETTINGS_KEY"
/* D43: the gateway-owned client-address channel. The launcher admits exactly one value for it,
 * so an app-supplied variable can never redefine the channel even if the gateway regressed. */
#define CLIENT_ADDRESS_ENV "PB_CLIENT_ADDRESS"
#define CLIENT_ADDRESS_HEADER "Remote-Address"

static int absolute(const char *p) { return p && p[0] == '/' && strlen(p) < MAX_ARG - 64; }
static int fmt(char *out, size_t n, const char *f, const char *a) {
    return snprintf(out, n, f, a) >= (int)n;
}
/* App variables (I8, D11) arrive on stdin as NUL-terminated NAME=VALUE entries, never in
 * argv. Names are validated again here: the launcher-controlled and reserved names can
 * never be set by the gateway, so a bug there cannot override the sandbox environment.
 * One name is gateway-owned (D43): the client-address header a worker reads. The launcher
 * admits it only with the fixed header name the gateway sets, so an app-supplied value can
 * never reach PocketBase even if the gateway stopped filtering it. */
#define MAX_ENV (1024 * 1024)
static char envbuf[MAX_ENV];
static size_t read_env(void) {
    size_t n = 0;
    for (;;) {
        ssize_t r = read(0, envbuf + n, MAX_ENV - n);
        if (r < 0) { if (errno == EINTR) continue; die("read environment"); }
        if (r == 0) break;
        n += (size_t)r;
        if (n == MAX_ENV) { fprintf(stderr, "environment too large\n"); exit(125); }
    }
    if (n && envbuf[n - 1] != '\0') { fprintf(stderr, "malformed environment\n"); exit(125); }
    return n;
}
/* The whole PLATFORM_ prefix is refused, which covers the launcher-set D44 directory names
 * (PLATFORM_APP_*) as well as the platform settings and the internal settings key. The list
 * below is the platform's own D11 list; a unit test in src/validate.rs fails if the two
 * diverge. PB_CLIENT_ADDRESS is the one name the gateway owns and the launcher still admits,
 * only with the pinned header value (see apply_env). */
static int allowed_name(const char *s, size_t len) {
    static const char *controlled[] = {"HOME","TMPDIR","TZ","PATH","GOMAXPROCS","GOMEMLIMIT","GOGC","GODEBUG","GOTRACEBACK","PB_TRUSTED_PROXY_HEADERS"};
    if (len < 1 || len > 128 || !((s[0] >= 'A' && s[0] <= 'Z') || s[0] == '_')) return 0;
    for (size_t i = 0; i < len; i++)
        if (!((s[i] >= 'A' && s[i] <= 'Z') || (s[i] >= '0' && s[i] <= '9') || s[i] == '_')) return 0;
    if (len == strlen(PUBLIC_URL_ENV) && !strncmp(s, PUBLIC_URL_ENV, len)) return 0;
    if ((len >= 3 && !strncmp(s, "LD_", 3)) || (len >= 9 && !strncmp(s, "PLATFORM_", 9))) return 0;
    for (size_t i = 0; i < sizeof(controlled) / sizeof(controlled[0]); i++)
        if (strlen(controlled[i]) == len && !strncmp(s, controlled[i], len)) return 0;
    return 1;
}
/* D72: "" (publish nothing) or exactly https://<host>: lowercase letters, digits, '.' and '-', labels
 * that do not start or end with '-', no port, userinfo, path or trailing dot, at most 253 host bytes. */
static int public_url_ok(const char *u) {
    if (!*u) return 1;
    if (strncmp(u, "https://", 8)) return 0;
    const char *h = u + 8;
    size_t n = strlen(h);
    if (n < 1 || n > 253 || h[0] == '.' || h[n - 1] == '.' || h[0] == '-') return 0;
    for (size_t i = 0; i < n; i++) {
        char c = h[i];
        if (!((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '.' || c == '-')) return 0;
        if (c == '-' && (h[i + 1] == '.' || h[i + 1] == '\0')) return 0;
        if (c == '.' && (h[i + 1] == '.' || h[i + 1] == '-')) return 0;
    }
    return 1;
}
static void apply_env(size_t n) {
    for (size_t off = 0; off < n;) {
        char *entry = envbuf + off;
        size_t len = strlen(entry);
        char *eq = strchr(entry, '=');
        if (!eq || !allowed_name(entry, (size_t)(eq - entry))) { fprintf(stderr, "invalid variable name\n"); exit(125); }
        *eq = '\0';
        // D43: the channel name is gateway-owned; only the fixed header name is admitted.
        if (!strcmp(entry, CLIENT_ADDRESS_ENV) && strcmp(eq + 1, CLIENT_ADDRESS_HEADER)) {
            fprintf(stderr, "invalid client address channel\n"); exit(125);
        }
        if (setenv(entry, eq + 1, 1)) die("environment");
        off += len + 1;
    }
    explicit_bzero(envbuf, n);
    int null = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (null < 0 || dup2(null, 0) < 0) die("stdin");
    close(null);
}
/* Common hardening shared by both modes, run before the filesystem policy. */
/* D37: the kernel picks a worker, never the gateway, when the container runs out of memory.
 * Raising the score needs no privilege. */
static void oom_preference(void) {
    int fd = open("/proc/self/oom_score_adj", O_WRONLY | O_CLOEXEC);
    if (fd < 0 || write(fd, "800", 3) != 3) die("oom_score_adj");
    close(fd);
}
/* D49: the per-app identity range, the same numbers as src/isolation.rs (checked by a unit
 * test there). uid = gid for every app; the gateway is CONTAINER_UID, never in this range. */
#define APP_ID_MIN 30000U
#define APP_ID_MAX 59999U
/* D95: the extension worker identities, a range of their own (also checked against src/isolation.rs). */
#define EXTENSION_ID_MIN 60000U
#define EXTENSION_ID_MAX 60999U
/* Fail closed unless this process is exactly one app identity with no privilege left: real,
 * effective and saved ids equal, uid = gid inside the app range, no supplementary groups and
 * every capability set (effective, permitted, inheritable, ambient) empty. */
static void verify_identity_in(unsigned lo, unsigned hi) {
    uid_t ru, eu, su; gid_t rg, eg, sg;
    if (getresuid(&ru, &eu, &su) || getresgid(&rg, &eg, &sg)) die("identity");
    if (ru != eu || ru != su || rg != eg || rg != sg || ru != rg || ru < lo || ru > hi) {
        fprintf(stderr, "worker identity %u/%u/%u:%u/%u/%u is not an app identity\n", ru, eu, su, rg, eg, sg);
        exit(125);
    }
    if (getgroups(0, NULL) != 0) { fprintf(stderr, "worker has supplementary groups\n"); exit(125); }
    struct __user_cap_header_struct h = {_LINUX_CAPABILITY_VERSION_3, 0};
    struct __user_cap_data_struct d[2];
    memset(d, 0, sizeof d);
    if (syscall(SYS_capget, &h, d)) die("capget");
    for (int i = 0; i < 2; i++)
        if (d[i].effective || d[i].permitted || d[i].inheritable) { fprintf(stderr, "worker holds capabilities\n"); exit(125); }
    for (int c = 0; c < 64; c++) {
        int r = prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_IS_SET, c, 0, 0);
        if (r < 0) break;
        if (r) { fprintf(stderr, "worker holds ambient capabilities\n"); exit(125); }
    }
}
static void verify_identity(void) { verify_identity_in(APP_ID_MIN, APP_ID_MAX); }
static void harden(const char *tmp, const char *cwd, size_t env_len, unsigned keep_fd3) {
    pid_t parent = getppid();
    if (prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) < 0 || getppid() != parent) die("parent death signal");
    verify_identity();
    /* SIGCONT is permitted across UIDs within one session. Isolate the
     * worker session even when Landlock signal scoping is unavailable. */
    if (setsid() < 0) die("worker session");
    umask(077);
    if (chdir(cwd) < 0) die("chdir");
    char settings_key[33] = {0};
    const char *key = getenv(PB_SETTINGS_KEY);
    if (key) {
        if (strlen(key) != 32) { fprintf(stderr, "invalid settings key\n"); exit(125); }
        memcpy(settings_key, key, 32);
    }
    /* D43: read the client-address channel before the environment is rebuilt, then drop it; the
     * address itself arrives per request in the header, never here. */
    const char *channel = getenv(CLIENT_ADDRESS_ENV);
    if (channel && (strlen(channel) != strlen(CLIENT_ADDRESS_HEADER) || strcmp(channel, CLIENT_ADDRESS_HEADER))) {
        fprintf(stderr, "invalid client address channel\n"); exit(125);
    }
    const char *pinned = getenv("PB_TRUSTED_PROXY_HEADERS");
    if (pinned && (strlen(pinned) != strlen(CLIENT_ADDRESS_HEADER) || strcmp(pinned, CLIENT_ADDRESS_HEADER))) {
        fprintf(stderr, "unexpected trusted-proxy channel\n"); exit(125);
    }
    if (clearenv()) die("environment");
    apply_env(env_len);
    if (settings_key[0] && setenv(PB_SETTINGS_KEY, settings_key, 1)) die("environment");
    explicit_bzero(settings_key, sizeof settings_key);
    if (setenv("HOME", tmp, 1) || setenv("TMPDIR", tmp, 1) ||
        setenv("TZ", "UTC", 1) || setenv("GOMAXPROCS", "2", 1)) die("environment");
    if (syscall(SYS_close_range, keep_fd3 ? 4U : 3U, ~0U, 0) < 0) die("close_range");
    oom_preference();
    /* Per-process limits only: not a disk quota or RSS cap. D33: the single-file cap is 2 GiB, a
     * backstop against one runaway file; the old 64 MiB capped data.db and uploads long before an
     * app could be large. The per-app storage allowance is the budget. */
    struct rlimit nofile = {512, 512}, fsize = {2ULL * 1024 * 1024 * 1024, 2ULL * 1024 * 1024 * 1024}, core = {0, 0};
    if (setrlimit(RLIMIT_NOFILE, &nofile) < 0 || setrlimit(RLIMIT_FSIZE, &fsize) < 0 ||
        setrlimit(RLIMIT_CORE, &core) < 0) die("resource limits");
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0) die("no_new_privs");
}
static int landlock_begin(int egress) {
    /* D49 second layer (LANDLOCK on). Egress off: connect is a handled right with no rule, so
     * every TCP connect is denied. Egress on: connect is left to the gateway's broker (D35); bind
     * stays one port. The seccomp network policy below applies either way. */
    struct ruleset attr = {FS_ALL, egress ? NET_BIND : (NET_BIND | NET_CONNECT), BIT(0) | BIT(1)};
    int fd = syscall(SYS_landlock_create_ruleset, &attr, sizeof(attr), 0);
    if (fd < 0) die("landlock_create_ruleset");
    return fd;
}
static void landlock_enforce(int fd) {
    if (syscall(SYS_landlock_restrict_self, fd, 0) < 0) die("landlock_restrict_self");
    close(fd);
}
/* A read-only file that only some images have (CA bundle, resolver config): granted if present. */
static void optional_rule(int fd, const char *path) {
    struct stat st;
    if (stat(path, &st) == 0 && S_ISREG(st.st_mode)) rule(fd, path, READ);
}
/* D35/D49/D95: the socket broker. bind(2) and connect(2) always wait for the
 * gateway, which answers with its own socket (bound to this worker's one port, or connected to
 * a checked destination) or an error; the worker's own call never runs. If the gateway is gone,
 * the kernel fails the call: there is no unbrokered fallback. */
static void broker_setup(void) {
    struct stat st;
    if (fstat(3, &st) < 0 || !S_ISSOCK(st.st_mode)) { fprintf(stderr, "socket broker missing\n"); exit(125); }
    scmp_filter_ctx ctx = seccomp_init(SCMP_ACT_ALLOW);
    if (!ctx) die("seccomp_init");
    check(seccomp_attr_set(ctx, SCMP_FLTATR_CTL_WAITKILL, 1), "seccomp wait-killable");
    check(seccomp_rule_add(ctx, SCMP_ACT_NOTIFY, SCMP_SYS(bind), 0), "notify bind");
    /* D95: connect is always brokered. With egress off the broker still answers one destination,
     * the private extension channel, and refuses every other connect (EACCES, as the filter did). */
    check(seccomp_rule_add(ctx, SCMP_ACT_NOTIFY, SCMP_SYS(connect), 0), "notify connect");
    check(seccomp_load(ctx), "seccomp_load notify");
    int listener = seccomp_notify_fd(ctx);
    if (listener < 0) { fprintf(stderr, "no seccomp listener\n"); exit(125); }
    char cbuf[CMSG_SPACE(sizeof(int))];
    memset(cbuf, 0, sizeof cbuf);
    char byte = 'L';
    struct iovec io = {&byte, 1};
    struct msghdr m = {0};
    m.msg_iov = &io; m.msg_iovlen = 1; m.msg_control = cbuf; m.msg_controllen = sizeof cbuf;
    struct cmsghdr *c = CMSG_FIRSTHDR(&m);
    c->cmsg_level = SOL_SOCKET; c->cmsg_type = SCM_RIGHTS; c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &listener, sizeof(int));
    if (sendmsg(3, &m, MSG_NOSIGNAL) != 1) die("socket broker handoff");
    close(listener);
    close(3);
    seccomp_release(ctx);
}
/* LANDLOCK argument: `on` makes the Landlock layer mandatory for this worker, `off` skips it. */
static int landlock_arg(const char *v) {
    if (!strcmp(v, "on")) return 1;
    if (!strcmp(v, "off")) return 0;
    fprintf(stderr, "invalid landlock mode\n"); exit(125);
}
static void require_landlock(void) {
    int abi = syscall(SYS_landlock_create_ruleset, NULL, 0, 1);
    if (abi < 0) die("Landlock unavailable");
    if (abi < REQUIRED_ABI) { fprintf(stderr, "Landlock ABI %d; require >=%d\n", abi, REQUIRED_ABI); exit(125); }
}
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--abi")) {
        int abi = syscall(SYS_landlock_create_ruleset, NULL, 0, 1);
        printf("%d\n", abi < 0 ? 0 : abi);
        return 0;
    }
    if (argc == 12 && !strcmp(argv[1], "serve")) {
        char *binary = argv[2], *release = argv[3], *data = argv[4], *tmp = argv[5], *portstr = argv[6];
        char *hooks_dir = argv[7];
        for (int i = 2; i <= 5; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        if (!absolute(hooks_dir)) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        char *end; unsigned long port = strtoul(portstr, &end, 10);
        if (!*portstr || *end || port < 1024 || port > 65535) { fprintf(stderr, "invalid port\n"); return 125; }
        int egress = 0;
        if (!strcmp(argv[8], "on")) egress = 1;
        else if (strcmp(argv[8], "off")) { fprintf(stderr, "invalid egress mode\n"); return 125; }
        unsigned long long memory = strtoull(argv[9], &end, 10);
        if (!*argv[9] || *end || (memory && (memory < (64ULL << 20) || memory > (1ULL << 40)))) {
            fprintf(stderr, "invalid memory limit\n"); return 125;
        }
        int landlock = landlock_arg(argv[10]);
        char *public_url = argv[11];
        if (!public_url_ok(public_url)) { fprintf(stderr, "invalid public url\n"); return 125; }
        if (landlock) require_landlock();
        char http[64], dataarg[MAX_ARG], migs[MAX_ARG], pub[MAX_ARG];
        char hooksarg[MAX_ARG], migarg[MAX_ARG], pubarg[MAX_ARG];
        if (snprintf(http, sizeof http, "--http=127.0.0.1:%lu", port) >= (int)sizeof http ||
            fmt(dataarg, sizeof dataarg, "--dir=%s", data) ||
            snprintf(migs, sizeof migs, "%s/pb_migrations", release) >= (int)sizeof migs ||
            snprintf(pub, sizeof pub, "%s/pb_public", release) >= (int)sizeof pub ||
            fmt(hooksarg, sizeof hooksarg, "--hooksDir=%s", hooks_dir) ||
            fmt(migarg, sizeof migarg, "--migrationsDir=%s", migs) ||
            fmt(pubarg, sizeof pubarg, "--publicDir=%s", pub)) return 125;
        harden(tmp, tmp, read_env(), 1);
        /* D44: tell app hooks where this worker's own directories are, as the exact paths given to
         * PocketBase. Set after the environment was cleared and app variables applied; the names
         * are PLATFORM_*, which allowed_name() refuses, so no app variable can set or override them. */
        if (setenv("PLATFORM_APP_PUBLIC_DIR", pub, 1) || setenv("PLATFORM_APP_RELEASE_DIR", release, 1) ||
            setenv("PLATFORM_APP_DATA_DIR", data, 1) || setenv("PLATFORM_APP_HOOKS_DIR", hooks_dir, 1)) die("environment");
        /* D99: the app's persistent workspace, inside its data directory (PLATFORM_*: never settable by the app). */
        char workspace[MAX_ARG];
        if (fmt(workspace, sizeof workspace, "%s/workspace", data) || setenv("PLATFORM_APP_WORKSPACE_DIR", workspace, 1)) die("environment");
        /* D72: the primary public URL, after app variables and from argv only: the name is refused in
         * the variable block, so nothing stored or inherited can have set it; empty publishes nothing. */
        if (*public_url && setenv(PUBLIC_URL_ENV, public_url, 1)) die("environment");
        /* D95: where the private extension channel is. Always the same value, from the launcher alone
         * (PLATFORM_* is refused in the variable block), so a call needs no configuration. */
        if (setenv("PLATFORM_EXTENSION_URL", EXTENSION_CHANNEL_URL, 1)) die("environment");
        if (memory) {
            /* D37: a kernel backstop on writable private memory (not RSS): measured Go/PocketBase
             * overhead is ~57 MiB above RSS at idle and more under load, so the backstop sits 256 MiB above the limit; the
             * gateway terminates on sampled RSS above the limit itself. */
            struct rlimit data_lim = {memory + (256ULL << 20), memory + (256ULL << 20)};
            char target[32];
            snprintf(target, sizeof target, "%llu", memory / 10 * 9);
            if (setrlimit(RLIMIT_DATA, &data_lim) < 0 || setenv("GOMEMLIMIT", target, 1)) die("memory limit");
        }
        if (landlock) {
            int fd = landlock_begin(egress);
            rule(fd, binary, EXEC | READ);
            rule(fd, release, READ | READDIR);   /* read-only: hooks, migrations, public, manifest */
            rule(fd, hooks_dir, READ | READDIR); /* platform-composed copy */
            rule(fd, data, FS_RW);
            rule(fd, tmp, FS_RW);
            rule(fd, "/dev/null", READ | WRITE);
            rule(fd, "/dev/urandom", READ);
            if (egress) {
                optional_rule(fd, "/etc/resolv.conf");
                optional_rule(fd, "/etc/ssl/certs/ca-certificates.crt");
            }
            struct port_rule net = {NET_BIND, port};
            if (syscall(SYS_landlock_add_rule, fd, 2, &net, 0) < 0) die("landlock port");
            landlock_enforce(fd);
        }
        broker_setup();
        filter(egress ? 2 : 1);
        char *args[] = {binary, "serve", http, dataarg, hooksarg, migarg, pubarg,
                        "--hooksWatch=false", "--automigrate=false", "--encryptionEnv=" PB_SETTINGS_KEY, NULL};
        execv(binary, args);
        die("exec PocketBase");
    }
    if (argc == 7 && !strcmp(argv[1], "extension")) {
        /* D95: argv = extension WORKER JOB_DIR MEMORY CPU_SECONDS LANDLOCK. The request arrives on stdin,
         * the result leaves on stdout; both are the gateway's pipes. Nothing app-controlled reaches
         * argv: the gateway passes a fixed worker path, its own job directory and registered limits. */
        char *worker = argv[2], *job = argv[3], *end;
        for (int i = 2; i <= 3; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        unsigned long long memory = strtoull(argv[4], &end, 10);
        if (!*argv[4] || *end || memory < (64ULL << 20) || memory > (16ULL << 30)) { fprintf(stderr, "invalid memory limit\n"); return 125; }
        unsigned long cpu = strtoul(argv[5], &end, 10);
        if (!*argv[5] || *end || cpu < 1 || cpu > 3600) { fprintf(stderr, "invalid cpu limit\n"); return 125; }
        int landlock = landlock_arg(argv[6]);
        if (landlock) require_landlock();
        pid_t parent = getppid();
        if (prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) < 0 || getppid() != parent) die("parent death signal");
        verify_identity_in(EXTENSION_ID_MIN, EXTENSION_ID_MAX);
        if (setsid() < 0) die("worker session");
        umask(077);
        if (chdir(job) < 0) die("chdir");
        /* Extension workers have a fixed environment independent of PocketBase's
         * variable policy. absolute() leaves room for both prefixes. */
        char home[MAX_ARG], tmpdir[MAX_ARG];
        snprintf(home, sizeof home, "HOME=%s", job);
        snprintf(tmpdir, sizeof tmpdir, "TMPDIR=%s", job);
        char *env[] = {home, tmpdir, "TZ=UTC", "LC_ALL=C", NULL};
        /* Only stdin, stdout and stderr survive. */
        for (int fd = 0; fd < 3; fd++) if (fcntl(fd, F_GETFD) < 0) { fprintf(stderr, "standard streams missing\n"); return 125; }
        if (syscall(SYS_close_range, 3U, ~0U, 0) < 0) die("close_range");
        oom_preference();
        struct rlimit nofile = {16, 16}, fsize = {0, 0}, core = {0, 0}, as = {memory, memory}, cpu_lim = {cpu, cpu + 2}, nproc = {8, 8};
        if (setrlimit(RLIMIT_NOFILE, &nofile) < 0 || setrlimit(RLIMIT_FSIZE, &fsize) < 0 || setrlimit(RLIMIT_CORE, &core) < 0 ||
            setrlimit(RLIMIT_AS, &as) < 0 || setrlimit(RLIMIT_CPU, &cpu_lim) < 0 || setrlimit(RLIMIT_NPROC, &nproc) < 0) die("resource limits");
        /* A write to a file would raise SIGXFSZ; the worker never writes one. */
        if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0) die("no_new_privs");
        if (landlock) {
            char dir[MAX_ARG];
            snprintf(dir, sizeof dir, "%s", worker);
            char *slash = strrchr(dir, '/');
            if (!slash || slash == dir) { fprintf(stderr, "invalid worker path\n"); return 125; }
            *slash = '\0';
            int fd = landlock_begin(0);
            rule(fd, dir, EXEC | READ | READDIR);        /* the worker, its bundled libpdfium.so, a script worker's site-packages */
            rule(fd, "/usr/lib", EXEC | READ | READDIR); /* the dynamic loader, libc and the python standard library (D101) */
            rule(fd, "/usr/bin", EXEC | READ);           /* a script worker's interpreter (/usr/bin/python3, D101) */
            optional_rule(fd, "/etc/ld.so.cache");
            optional_rule(fd, "/etc/mime.types");        /* Python's mimetypes opens it at import (D101) */
            rule(fd, job, FS_RW);
            rule(fd, "/dev/null", READ | WRITE);
            landlock_enforce(fd);
        }
        filter(3);
        char *args[] = {worker, NULL};
        execve(worker, args, env);
        die("exec extension worker");
    }
    if (argc == 6 && !strcmp(argv[1], "native-log")) {
        /* D82: argv = native-log GATEWAY DATA_DIR LANDLOCK QUERY (a short JSON
         * text, bound values only). Runs `GATEWAY native-log-read DATA_DIR QUERY`
         * as the app: it reads the log database in the app's own pb_data, so the -wal/-shm files
         * its open creates are the app's. Same identity check and hardening as the worker; no
         * TCP at all, no other app's files, no platform data. */
        char *gateway = argv[2], *data = argv[3];
        for (int i = 2; i <= 3; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        if (strlen(argv[5]) >= MAX_ARG) { fprintf(stderr, "query too long\n"); return 125; }
        int landlock = landlock_arg(argv[4]);
        if (landlock) require_landlock();
        harden(data, data, 0, 0);
        if (landlock) {
            int fd = landlock_begin(0);
            rule(fd, gateway, EXEC | READ);
            rule(fd, "/usr/lib", EXEC | READ | READDIR); /* the dynamic loader and libc */
            optional_rule(fd, "/etc/ld.so.cache");
            rule(fd, data, FS_RW);                       /* SQLite creates -wal/-shm here, as the app */
            rule(fd, "/dev/null", READ | WRITE);
            landlock_enforce(fd);
        }
        filter(0);
        execl(gateway, gateway, "native-log-read", data, argv[5], (char *)NULL);
        die("exec native-log-read");
    }
    if (argc == 8 && !strcmp(argv[1], "provision")) {
        char *binary = argv[2], *data = argv[3], *tmp = argv[4], *hooks = argv[5], *migs = argv[6];
        for (int i = 2; i <= 6; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        int landlock = landlock_arg(argv[7]);
        if (landlock) require_landlock();
        char dataarg[MAX_ARG], hooksarg[MAX_ARG], migarg[MAX_ARG];
        if (fmt(dataarg, sizeof dataarg, "--dir=%s", data) ||
            fmt(hooksarg, sizeof hooksarg, "--hooksDir=%s", hooks) ||
            fmt(migarg, sizeof migarg, "--migrationsDir=%s", migs)) return 125;
        harden(tmp, tmp, 0, 0);
        if (landlock) {
            int fd = landlock_begin(0);
            rule(fd, binary, EXEC | READ);
            rule(fd, hooks, READ | READDIR);     /* image-owned provisioning hook, never ./data */
            rule(fd, migs, READ | READDIR);      /* empty: the release's migrations never run here */
            rule(fd, data, FS_RW);
            rule(fd, tmp, FS_RW);                /* FIFO and result file */
            rule(fd, "/dev/null", READ | WRITE);
            rule(fd, "/dev/urandom", READ);
            /* No network rule at all: every TCP bind and connect is denied. */
            landlock_enforce(fd);
        }
        filter(0);
        char *args[] = {binary, "migrate", "up", dataarg, hooksarg, migarg,
                        "--hooksWatch=false", "--automigrate=false", "--encryptionEnv=" PB_SETTINGS_KEY, NULL};
        /* Keep the gateway's diagnostic pipe launcher-only. PocketBase can read
         * credentials, so both of its output streams go to stdout (discarded by
         * the gateway). On exec failure the diagnostic pipe is still open here. */
        int diagnostic = fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 3);
        if (diagnostic < 0 || dup2(STDOUT_FILENO, STDERR_FILENO) < 0) die("provision stderr");
        execv(binary, args);
        dprintf(diagnostic, "exec PocketBase: %s\n", strerror(errno));
        return 125;
    }
    fprintf(stderr, "usage: launcher --abi | serve BINARY RELEASE DATA TMP PORT HOOKS EGRESS MEMORY LANDLOCK PUBLIC_URL | provision BINARY DATA TMP HOOKS MIGRATIONS LANDLOCK | native-log GATEWAY DATA LANDLOCK QUERY | extension WORKER JOB MEMORY CPU LANDLOCK\n");
    return 125;
}
