/* Worker launcher: per-app identity check + seccomp (+ optional Landlock ABI >= 6), then exec
 * of stock PocketBase. Ported from the PB1 spike launcher (docs/porting-plan.md). The trusted
 * gateway is the only caller; it passes already-validated absolute paths. No app-controlled
 * argument reaches this program. Every setup failure exits 125 and nothing runs: there is no
 * unrestricted fallback.
 *
 *   launcher --abi          (prints the Landlock ABI, 0 when Landlock is unavailable)
 *   launcher serve     BINARY RELEASE_DIR DATA_DIR TMP_DIR PORT HOOKS_DIR EGRESS MEMORY LANDLOCK
 *                      < NAME=VALUE\0...   (I8; D35-D37, D49)
 *   launcher provision BINARY DATA_DIR TMP_DIR HOOKS_DIR MIGRATIONS_DIR LANDLOCK  (D6: no TCP)
 *   launcher native-log BINARY DATA_DIR (rows|settings) LANDLOCK
 *                      < request\0 (D82: a host-only read of PocketBase's own log)
 *
 * D49: the gateway starts this program already switched to the app's own uid/gid (one
 * persistent pair per app, no supplementary groups). The launcher refuses to run unless that
 * identity is exactly an app identity (real = effective = saved, uid = gid, inside the app
 * range, never root or the gateway) with every capability set empty; no_new_privs then keeps
 * it that way. Filesystem isolation is ordinary ownership and modes on ./data; LANDLOCK `on`
 * adds the Landlock policy below as a second layer (`off` when the gateway's isolation mode
 * does not use it). Network isolation never depends on Landlock: in serve mode bind(2) (and,
 * with EGRESS `on`, connect(2)) is a seccomp user notification decided by the gateway's broker
 * over fd 3, which binds or connects its own socket to a checked address; with EGRESS `off`
 * connect(2) is refused by the filter itself. Provision mode refuses bind, listen and connect.
 *
 * D43: the gateway forwards the resolved client address of each request in the Remote-Address
 * header. Stock PocketBase is told to read exactly that header by the image-owned provisioning
 * hook (launcher/provision/pb_hooks/client_address.pb.js), which is outside the platform's
 * settings interface. The launcher only confirms the channel is the one the platform pinned:
 * an inherited PB_TRUSTED_PROXY_HEADERS with any other value, or the gateway's
 * PB_CLIENT_ADDRESS with any value other than the header name, exits 125 and no worker runs.
 *
 * D82: native-log mode runs the gateway's fixed native-log query against the app's own pb_data
 * as the app's identity and prints the raw rows as JSON on stdout. Opening a WAL database
 * creates its `-wal`/`-shm` side files, owned by whoever opened it, so a read under any other
 * identity (the gateway's, which also holds DAC_OVERRIDE) could leave them gateway-owned and
 * the app's next write would fail with SQLITE_CANTOPEN. Running the read as the app makes every
 * file its open creates the app's own. The statement text is fixed here and the caller supplies
 * only bound values, so nothing app-controlled can become SQL; the second argument may be
 * `settings`, which reads the retention note's `_params` row from data.db instead.
 *
 * MEMORY is 0 (unlimited) or bytes (D37): RLIMIT_DATA backstop plus a GOMEMLIMIT target.
 *
 * D72: serve also publishes PUBLIC_URL_ENV (the build-time name, `gateway names`) as the app's primary
 * public URL, from the PUBLIC_URL argument: "" publishes nothing (fail closed); otherwise it must be
 * https://<lowercase host>, no port, path or userinfo, or the launcher exits 125. The name is refused
 * from the variable block (allowed_name), so it can only come from that argument.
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
#include <sqlite3.h>
#include <sys/uio.h>
#include <time.h>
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
/* mode: 0 provision (no TCP at all), 1 serve egress off, 2 serve egress on. */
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
    /* D49 network policy without Landlock. Egress off: every connect is refused here (loopback,
     * siblings, the management API, private and metadata addresses, IPv4 and IPv6). Serve-mode
     * bind is decided by the broker (notification filter, see broker_setup). Provision: no TCP. */
    if (mode != 2) deny(ctx,"connect",refused);
    if (mode == 0) { deny(ctx,"bind",refused); deny(ctx,"listen",refused); }
    check(seccomp_load(ctx),"seccomp_load");
    seccomp_release(ctx);
}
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
/* Fail closed unless this process is exactly one app identity with no privilege left: real,
 * effective and saved ids equal, uid = gid inside the app range, no supplementary groups and
 * every capability set (effective, permitted, inheritable, ambient) empty. */
static void verify_identity(void) {
    uid_t ru, eu, su; gid_t rg, eg, sg;
    if (getresuid(&ru, &eu, &su) || getresgid(&rg, &eg, &sg)) die("identity");
    if (ru != eu || ru != su || rg != eg || rg != sg || ru != rg || ru < APP_ID_MIN || ru > APP_ID_MAX) {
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
/* D35/D49: the socket broker. bind(2) always, and connect(2) with egress on, wait for the
 * gateway, which answers with its own socket (bound to this worker's one port, or connected to
 * a checked destination) or an error; the worker's own call never runs. If the gateway is gone,
 * the kernel fails the call: there is no unbrokered fallback. */
static void broker_setup(int egress) {
    struct stat st;
    if (fstat(3, &st) < 0 || !S_ISSOCK(st.st_mode)) { fprintf(stderr, "socket broker missing\n"); exit(125); }
    scmp_filter_ctx ctx = seccomp_init(SCMP_ACT_ALLOW);
    if (!ctx) die("seccomp_init");
    check(seccomp_attr_set(ctx, SCMP_FLTATR_CTL_WAITKILL, 1), "seccomp wait-killable");
    check(seccomp_rule_add(ctx, SCMP_ACT_NOTIFY, SCMP_SYS(bind), 0), "notify bind");
    if (egress) check(seccomp_rule_add(ctx, SCMP_ACT_NOTIFY, SCMP_SYS(connect), 0), "notify connect");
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
/* D82: the native-log query, run as the app. The bounds mirror src/native_logs.rs, which
 * produces this program's request and parses its answer: `message` is read as at most 32 KiB of
 * raw bytes plus its length, `data` at most 64 KiB plus its length, `id` and `created` at most
 * 64 bytes. The answer is one JSON object — `{"rows": [[id, level, message, message_bytes, data,
 * data_bytes, created], ...]}`, `{"oldest": <created|null>}` for a retention probe, or
 * `{"settings": <value|null>, "settings_bytes": n}` — with every blob a JSON string and
 * `{"error": <sqlite code>}` when the database cannot answer. Decoding, bounds and redaction
 * stay in the gateway, exactly where they were. */
#define NL_RAW_MESSAGE 32768
#define NL_MAX_DATA 65536
#define NL_MAX_SETTINGS 262144
#define NL_ROW_LIMIT 16777216
#define NL_MAX_ROWS 1000
#define NL_DEADLINE_SECONDS 5
#define NL_REQUEST_MAX (1024 * 1024)
#define NL_STR2(x) #x
#define NL_STR(x) NL_STR2(x)
#define NL_ROWS_SQL \
    "SELECT substr(CAST(id AS BLOB),1,64), level, " \
    "substr(CAST(message AS BLOB),1," NL_STR(NL_RAW_MESSAGE) "), length(CAST(message AS BLOB)), " \
    "substr(CAST(data AS BLOB),1," NL_STR(NL_MAX_DATA) "), length(CAST(data AS BLOB)), " \
    "substr(CAST(created AS BLOB),1,64) FROM _logs" \
    " WHERE (substr(CAST(created AS BLOB),1,64) >= ?1 OR ?1 IS NULL)" \
    " AND (substr(CAST(created AS BLOB),1,64) < ?2 OR ?2 IS NULL)" \
    " AND (CAST(level AS INTEGER) >= ?3)" \
    " AND (substr(CAST(created AS BLOB),1,64) < ?4 OR ?4 IS NULL)" \
    " ORDER BY created DESC, id DESC LIMIT ?5"
#define NL_OLDEST_SQL \
    "SELECT substr(CAST(created AS BLOB),1,64) FROM _logs ORDER BY created ASC LIMIT 1"
#define NL_SETTINGS_SQL \
    "SELECT substr(CAST(value AS BLOB),1," NL_STR(NL_MAX_SETTINGS) \
    "), length(CAST(value AS BLOB)) FROM _params WHERE key='settings'"

/* Positive once the deadline has passed; SQLite calls it every 1000 VM steps. */
static int nl_expired(void *arg) {
    const time_t *deadline = arg;
    return time(NULL) >= *deadline;
}

/* A JSON string holding `s` byte for byte, except that a byte sequence that is not valid UTF-8
 * becomes U+FFFD — what a lossy decode of the same bytes produced when the gateway read them
 * itself. */
static void nl_json_bytes(const unsigned char *s, size_t n) {
    const unsigned char *end = s + n;
    putchar('"');
    while (s < end) {
        unsigned char c = *s;
        if (c < 0x80) {
            if (c == '"' || c == '\\') printf("\\%c", c);
            else if (c == '\n') fputs("\\n", stdout);
            else if (c == '\r') fputs("\\r", stdout);
            else if (c == '\t') fputs("\\t", stdout);
            else if (c < 0x20 || c == 0x7f) printf("\\u%04x", c);
            else putchar(c);
            s++;
            continue;
        }
        size_t len = 0;
        unsigned cp = 0, lowest = 0;
        if (c >= 0xc2 && c <= 0xdf) { len = 2; cp = c & 0x1f; lowest = 0x80; }
        else if (c >= 0xe0 && c <= 0xef) { len = 3; cp = c & 0x0f; lowest = 0x800; }
        else if (c >= 0xf0 && c <= 0xf4) { len = 4; cp = c & 0x07; lowest = 0x10000; }
        int ok = len && (size_t)(end - s) >= len;
        for (size_t i = 1; ok && i < len; i++) {
            if ((s[i] & 0xc0) != 0x80) ok = 0;
            else cp = (cp << 6) | (s[i] & 0x3f);
        }
        if (ok && (cp < lowest || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff))) ok = 0;
        if (!ok) { fputs("\\ufffd", stdout); s++; continue; }
        for (size_t i = 0; i < len; i++) putchar(s[i]);
        s += len;
    }
    putchar('"');
}

/* One blob column of the current row, as that JSON string (or null). */
static void nl_json_column(sqlite3_stmt *stmt, int col) {
    if (sqlite3_column_type(stmt, col) == SQLITE_NULL) { fputs("null", stdout); return; }
    nl_json_bytes(sqlite3_column_text(stmt, col), (size_t)sqlite3_column_bytes(stmt, col));
}

/* An integer column, or JSON null when the stored value is not one. */
static void nl_json_integer(sqlite3_stmt *stmt, int col) {
    if (sqlite3_column_type(stmt, col) != SQLITE_INTEGER) fputs("null", stdout);
    else printf("%lld", (long long)sqlite3_column_int64(stmt, col));
}

/* The request block: five NUL-terminated `KIND\nVALUE` entries in query order — `since` (s),
 * `until` (s), the level floor (i), the keyset cursor's `created` (s) and the row `limit` (i).
 * An empty text value binds NULL, which filters nothing; a limit of -1 is the retention probe. */
static void nl_request(char *buf, size_t n, char **value, sqlite3_int64 *num) {
    static const char *kinds[] = {"s", "s", "i", "s", "i"};
    int entries = 0;
    for (size_t off = 0; off < n;) {
        char *entry = buf + off;
        char *end_of_entry = memchr(entry, '\0', n - off);
        if (!end_of_entry || entries == 5) {
            fprintf(stderr, "malformed native-log request\n"); exit(125);
        }
        off += (size_t)(end_of_entry - entry) + 1;
        char *newline = memchr(entry, '\n', (size_t)(end_of_entry - entry));
        if (!newline) { fprintf(stderr, "malformed native-log request\n"); exit(125); }
        *newline++ = '\0';
        if (strcmp(entry, kinds[entries])) {
            fprintf(stderr, "malformed native-log request\n"); exit(125);
        }
        if (kinds[entries][0] == 'i') {
            char *end;
            errno = 0;
            long long v = strtoll(newline, &end, 10);
            if (errno || *end || !*newline) { fprintf(stderr, "malformed native-log request\n"); exit(125); }
            num[entries] = v;
        }
        value[entries] = newline;
        entries++;
    }
    if (entries != 5 || num[4] < -1 || num[4] > NL_MAX_ROWS) {
        fprintf(stderr, "malformed native-log request\n"); exit(125);
    }
}

static void nl_bind(sqlite3_stmt *stmt, int i, char **value, sqlite3_int64 *num) {
    int rc = (i == 2 || i == 4)
        ? sqlite3_bind_int64(stmt, i + 1, num[i])
        : (*value[i] ? sqlite3_bind_text(stmt, i + 1, value[i], -1, SQLITE_STATIC)
                     : sqlite3_bind_null(stmt, i + 1));
    if (rc != SQLITE_OK) { fprintf(stderr, "bind native-log query\n"); exit(125); }
}

/* The request arrives on stdin, so it is read before harden() rewires stdin to /dev/null. */
static char nl_buf[NL_REQUEST_MAX];
static size_t nl_read_request(void) {
    size_t n = 0;
    while (n < NL_REQUEST_MAX) {
        ssize_t r = read(0, nl_buf + n, NL_REQUEST_MAX - n);
        if (r < 0) { if (errno == EINTR) continue; die("read native-log request"); }
        if (r == 0) break;
        n += (size_t)r;
    }
    if (n == NL_REQUEST_MAX) { fprintf(stderr, "native-log request too large\n"); exit(125); }
    return n;
}

static void native_log(const char *data, unsigned settings, size_t n) {
    char path[MAX_ARG];
    char *value[5];
    sqlite3_int64 num[5] = {0};
    if (settings && n) { fprintf(stderr, "malformed native-log request\n"); exit(125); }
    if (!settings) nl_request(nl_buf, n, value, num);
    const char *file = settings ? "data.db" : "auxiliary.db";
    int len = snprintf(path, sizeof path, "%s/%s", data, file);
    if (len < 0 || len >= (int)sizeof path) { fprintf(stderr, "path too long\n"); exit(125); }
    struct stat st;
    if (lstat(path, &st)) {
        if (errno == ENOENT) { printf(settings ? "{\"settings\":null}\n" : "{\"rows\":[]}\n"); exit(0); }
        fprintf(stderr, "native-log database: %s\n", strerror(errno)); exit(125);
    }
    /* The same checks src/native_logs.rs made before it opened the file: the worker owns
     * pb_data, so the database may be a link to another app's or the platform's files. */
    if (!S_ISREG(st.st_mode) || st.st_nlink != 1) {
        fprintf(stderr, "native-log database is not a single regular file\n"); exit(125);
    }
    sqlite3 *db = NULL;
    if (sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX | SQLITE_OPEN_NOFOLLOW, NULL) != SQLITE_OK) {
        fprintf(stderr, "open native-log database: %s\n", db ? sqlite3_errmsg(db) : "no memory"); exit(125);
    }
    /* App-controlled input: nothing may write, hostile schema content is not trusted, a row or
     * value past NL_ROW_LIMIT is refused by SQLite, and the read is interrupted at the deadline
     * whatever the database makes it do. */
    sqlite3_db_config(db, SQLITE_DBCONFIG_DEFENSIVE, 1, NULL);
    sqlite3_db_config(db, SQLITE_DBCONFIG_TRUSTED_SCHEMA, 0, NULL);
    sqlite3_limit(db, SQLITE_LIMIT_LENGTH, NL_ROW_LIMIT);
    sqlite3_busy_timeout(db, 2000);
    sqlite3_exec(db, "PRAGMA query_only=1", NULL, NULL, NULL);
    time_t deadline = time(NULL) + NL_DEADLINE_SECONDS;
    sqlite3_progress_handler(db, 1000, nl_expired, &deadline);
    int probe = settings || num[4] < 0;
    const char *sql = settings ? NL_SETTINGS_SQL : probe ? NL_OLDEST_SQL : NL_ROWS_SQL;
    sqlite3_stmt *stmt = NULL;
    if (sqlite3_prepare_v2(db, sql, -1, &stmt, NULL) != SQLITE_OK) {
        printf("{\"error\":%d}\n", sqlite3_extended_errcode(db));
        exit(0);
    }
    if (!probe) for (int i = 0; i < 5; i++) nl_bind(stmt, i, value, num);
    int rc = sqlite3_step(stmt);
    if (settings) {
        if (rc != SQLITE_ROW) {
            printf("{\"settings\":null}\n");
        } else {
            fputs("{\"settings\":", stdout);
            nl_json_column(stmt, 0);
            printf(",\"settings_bytes\":%lld}\n", (long long)sqlite3_column_int64(stmt, 1));
        }
        exit(0);
    }
    if (probe) {
        if (rc == SQLITE_ROW) {
            fputs("{\"oldest\":", stdout);
            nl_json_column(stmt, 0);
            fputs("}\n", stdout);
        } else if (rc == SQLITE_DONE) {
            printf("{\"oldest\":null}\n");
        } else {
            printf("{\"error\":%d}\n", sqlite3_extended_errcode(db));
        }
        exit(0);
    }
    fputs("{\"rows\":[", stdout);
    int rows = 0;
    while (rc == SQLITE_ROW) {
        if (rows++) fputc(',', stdout);
        fputc('[', stdout);
        nl_json_column(stmt, 0);
        fputc(',', stdout);
        nl_json_integer(stmt, 1);
        fputc(',', stdout);
        nl_json_column(stmt, 2);
        fputc(',', stdout);
        nl_json_integer(stmt, 3);
        fputc(',', stdout);
        nl_json_column(stmt, 4);
        fputc(',', stdout);
        nl_json_integer(stmt, 5);
        fputc(',', stdout);
        nl_json_column(stmt, 6);
        fputc(']', stdout);
        rc = sqlite3_step(stmt);
    }
    if (rc == SQLITE_DONE) fputs("]}\n", stdout);
    else printf("],\"error\":%d}\n", sqlite3_extended_errcode(db));
    exit(0);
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
        /* D72: the primary public URL, after app variables and from argv only: the name is refused in
         * the variable block, so nothing stored or inherited can have set it; empty publishes nothing. */
        if (*public_url && setenv(PUBLIC_URL_ENV, public_url, 1)) die("environment");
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
        broker_setup(egress);
        filter(egress ? 2 : 1);
        char *args[] = {binary, "serve", http, dataarg, hooksarg, migarg, pubarg,
                        "--hooksWatch=false", "--automigrate=false", "--encryptionEnv=" PB_SETTINGS_KEY, NULL};
        execv(binary, args);
        die("exec PocketBase");
    }
    if (argc == 6 && !strcmp(argv[1], "native-log")) {
        /* D82: argv = native-log BINARY DATA_DIR (rows|settings) LANDLOCK. BINARY is unused but
         * kept so every mode takes the same "gateway names" arguments in the same order. */
        char *data = argv[3];
        if (strcmp(argv[4], "rows") && strcmp(argv[4], "settings")) {
            fprintf(stderr, "invalid native-log mode\n"); return 125;
        }
        for (int i = 2; i <= 3; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        int landlock = landlock_arg(argv[5]);
        if (landlock) require_landlock();
        size_t n = nl_read_request();
        /* pb_data is the worker's working directory and its identity must be its own. */
        harden(data, data, 0, 0);
        if (landlock) {
            int fd = landlock_begin(0);
            rule(fd, data, FS_RW); /* SQLite creates -wal/-shm here, as the app */
            rule(fd, "/dev/null", WRITE);
            landlock_enforce(fd);
        }
        native_log(data, !strcmp(argv[4], "settings"), n);
        return 0;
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
    fprintf(stderr, "usage: launcher --abi | serve BINARY RELEASE DATA TMP PORT HOOKS EGRESS MEMORY LANDLOCK PUBLIC_URL | provision BINARY DATA TMP HOOKS MIGRATIONS LANDLOCK | native-log BINARY DATA (rows|settings) LANDLOCK\n");
    return 125;
}
