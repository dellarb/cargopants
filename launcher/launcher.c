/* Sandbox launcher: Linux Landlock ABI >= 6 + seccomp, then exec of stock PocketBase.
 * Ported from the PB1 spike launcher (docs/porting-plan.md). The trusted gateway is
 * the only caller; it passes already-validated absolute paths. No app-controlled
 * argument reaches this program. Every setup failure exits 125 and nothing runs:
 * there is no unrestricted fallback.
 *
 *   launcher --abi
 *   launcher serve     BINARY RELEASE_DIR DATA_DIR TMP_DIR PORT  < NAME=VALUE\0...   (I8)
 *   launcher provision BINARY DATA_DIR TMP_DIR HOOKS_DIR MIGRATIONS_DIR   (D6: no TCP at all)
 */
#define _GNU_SOURCE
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
#include <sys/syscall.h>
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
static void filter(void) {
    scmp_filter_ctx ctx = seccomp_init(SCMP_ACT_ALLOW);
    if (!ctx) die("seccomp_init");
    uint32_t no = SCMP_ACT_ERRNO(EPERM);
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
        "semget","semop","semtimedop","semctl","mq_open","mq_unlink","mq_timedsend","mq_timedreceive"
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
    for (unsigned t=0;t<16;t++) if(t!=SOCK_STREAM)
        check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A1(SCMP_CMP_MASKED_EQ,15,t)),"socket type");
    for (unsigned p=1;p<IPPROTO_TCP;p++)
        check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A2(SCMP_CMP_EQ,p)),"socket protocol");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(socket),1,SCMP_A2(SCMP_CMP_GT,IPPROTO_TCP)),"socket protocol");
    check(seccomp_rule_add(ctx,no,SCMP_SYS(prlimit64),1,SCMP_A0(SCMP_CMP_NE,0)),"other process rlimits");
    check(seccomp_load(ctx),"seccomp_load");
    seccomp_release(ctx);
}
#ifndef REQUIRED_ABI
#define REQUIRED_ABI 6
#endif
#define MAX_ARG 4096

static int absolute(const char *p) { return p && p[0] == '/' && strlen(p) < MAX_ARG - 64; }
static int fmt(char *out, size_t n, const char *f, const char *a) {
    return snprintf(out, n, f, a) >= (int)n;
}
/* App variables (I8, D11) arrive on stdin as NUL-terminated NAME=VALUE entries, never in
 * argv. Names are validated again here: the launcher-controlled and reserved names can
 * never be set by the gateway, so a bug there cannot override the sandbox environment. */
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
static int allowed_name(const char *s, size_t len) {
    static const char *controlled[] = {"HOME","TMPDIR","TZ","PATH","GOMAXPROCS","GOMEMLIMIT","GOGC","GODEBUG","GOTRACEBACK"};
    if (len < 1 || len > 128 || !((s[0] >= 'A' && s[0] <= 'Z') || s[0] == '_')) return 0;
    for (size_t i = 0; i < len; i++)
        if (!((s[i] >= 'A' && s[i] <= 'Z') || (s[i] >= '0' && s[i] <= '9') || s[i] == '_')) return 0;
    if ((len >= 3 && !strncmp(s, "LD_", 3)) || (len >= 9 && !strncmp(s, "PLATFORM_", 9))) return 0;
    for (size_t i = 0; i < sizeof(controlled) / sizeof(controlled[0]); i++)
        if (strlen(controlled[i]) == len && !strncmp(s, controlled[i], len)) return 0;
    return 1;
}
static void apply_env(size_t n) {
    for (size_t off = 0; off < n;) {
        char *entry = envbuf + off;
        size_t len = strlen(entry);
        char *eq = strchr(entry, '=');
        if (!eq || !allowed_name(entry, (size_t)(eq - entry))) { fprintf(stderr, "invalid variable name\n"); exit(125); }
        *eq = '\0';
        if (setenv(entry, eq + 1, 1)) die("environment");
        off += len + 1;
    }
    explicit_bzero(envbuf, n);
    int null = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (null < 0 || dup2(null, 0) < 0) die("stdin");
    close(null);
}
/* Common hardening shared by both modes, run before the filesystem policy. */
static void harden(const char *tmp, const char *cwd, size_t env_len) {
    pid_t parent = getppid();
    if (prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) < 0 || getppid() != parent) die("parent death signal");
    if (chdir(cwd) < 0) die("chdir");
    if (clearenv()) die("environment");
    apply_env(env_len);
    if (setenv("HOME", tmp, 1) || setenv("TMPDIR", tmp, 1) ||
        setenv("TZ", "UTC", 1) || setenv("GOMAXPROCS", "2", 1)) die("environment");
    if (syscall(SYS_close_range, 3U, ~0U, 0) < 0) die("close_range");
    /* Per-process limits only: not a disk quota or RSS cap. D33: the single-file cap is 2 GiB, a
     * backstop against one runaway file; the old 64 MiB capped data.db and uploads long before an
     * app could be large. The per-app storage allowance is the budget. */
    struct rlimit nofile = {512, 512}, fsize = {2ULL * 1024 * 1024 * 1024, 2ULL * 1024 * 1024 * 1024}, core = {0, 0};
    if (setrlimit(RLIMIT_NOFILE, &nofile) < 0 || setrlimit(RLIMIT_FSIZE, &fsize) < 0 ||
        setrlimit(RLIMIT_CORE, &core) < 0) die("resource limits");
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0) die("no_new_privs");
}
static int landlock_begin(void) {
    struct ruleset attr = {FS_ALL, NET_BIND | NET_CONNECT, BIT(0) | BIT(1)};
    int fd = syscall(SYS_landlock_create_ruleset, &attr, sizeof(attr), 0);
    if (fd < 0) die("landlock_create_ruleset");
    return fd;
}
static void landlock_enforce(int fd) {
    if (syscall(SYS_landlock_restrict_self, fd, 0) < 0) die("landlock_restrict_self");
    close(fd);
    filter();
}
int main(int argc, char **argv) {
    int abi = syscall(SYS_landlock_create_ruleset, NULL, 0, 1);
    if (abi < 0) die("Landlock unavailable");
    if (argc == 2 && !strcmp(argv[1], "--abi")) { printf("%d\n", abi); return 0; }
    if (abi < REQUIRED_ABI) { fprintf(stderr, "Landlock ABI %d; require >=%d\n", abi, REQUIRED_ABI); return 125; }
    if (argc >= 2 && !strcmp(argv[1], "serve") && argc == 7) {
        char *binary = argv[2], *release = argv[3], *data = argv[4], *tmp = argv[5], *portstr = argv[6];
        for (int i = 2; i <= 5; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        char *end; unsigned long port = strtoul(portstr, &end, 10);
        if (!*portstr || *end || port < 1024 || port > 65535) { fprintf(stderr, "invalid port\n"); return 125; }
        char http[64], dataarg[MAX_ARG], hooks[MAX_ARG], migs[MAX_ARG], pub[MAX_ARG];
        char hooksarg[MAX_ARG], migarg[MAX_ARG], pubarg[MAX_ARG];
        if (snprintf(http, sizeof http, "--http=127.0.0.1:%lu", port) >= (int)sizeof http ||
            fmt(dataarg, sizeof dataarg, "--dir=%s", data) ||
            snprintf(hooks, sizeof hooks, "%s/pb_hooks", release) >= (int)sizeof hooks ||
            snprintf(migs, sizeof migs, "%s/pb_migrations", release) >= (int)sizeof migs ||
            snprintf(pub, sizeof pub, "%s/pb_public", release) >= (int)sizeof pub ||
            fmt(hooksarg, sizeof hooksarg, "--hooksDir=%s", hooks) ||
            fmt(migarg, sizeof migarg, "--migrationsDir=%s", migs) ||
            fmt(pubarg, sizeof pubarg, "--publicDir=%s", pub)) return 125;
        harden(tmp, tmp, read_env());
        int fd = landlock_begin();
        rule(fd, binary, EXEC | READ);
        rule(fd, release, READ | READDIR);   /* read-only: hooks, migrations, public, manifest */
        rule(fd, data, FS_RW);
        rule(fd, tmp, FS_RW);
        rule(fd, "/dev/null", READ | WRITE);
        rule(fd, "/dev/urandom", READ);
        struct port_rule net = {NET_BIND, port};
        if (syscall(SYS_landlock_add_rule, fd, 2, &net, 0) < 0) die("landlock port");
        landlock_enforce(fd);
        char *args[] = {binary, "serve", http, dataarg, hooksarg, migarg, pubarg,
                        "--hooksWatch=false", "--automigrate=false", NULL};
        execv(binary, args);
        die("exec PocketBase");
    }
    if (argc >= 2 && !strcmp(argv[1], "provision") && argc == 7) {
        char *binary = argv[2], *data = argv[3], *tmp = argv[4], *hooks = argv[5], *migs = argv[6];
        for (int i = 2; i <= 6; i++) if (!absolute(argv[i])) { fprintf(stderr, "paths must be absolute\n"); return 125; }
        char dataarg[MAX_ARG], hooksarg[MAX_ARG], migarg[MAX_ARG];
        if (fmt(dataarg, sizeof dataarg, "--dir=%s", data) ||
            fmt(hooksarg, sizeof hooksarg, "--hooksDir=%s", hooks) ||
            fmt(migarg, sizeof migarg, "--migrationsDir=%s", migs)) return 125;
        harden(tmp, tmp, 0);
        int fd = landlock_begin();
        rule(fd, binary, EXEC | READ);
        rule(fd, hooks, READ | READDIR);     /* image-owned provisioning hook, never ./data */
        rule(fd, migs, READ | READDIR);      /* empty: the release's migrations never run here */
        rule(fd, data, FS_RW);
        rule(fd, tmp, FS_RW);                /* FIFO and result file */
        rule(fd, "/dev/null", READ | WRITE);
        rule(fd, "/dev/urandom", READ);
        /* No network rule at all: every TCP bind and connect is denied. */
        landlock_enforce(fd);
        char *args[] = {binary, "migrate", "up", dataarg, hooksarg, migarg,
                        "--hooksWatch=false", "--automigrate=false", NULL};
        execv(binary, args);
        die("exec PocketBase");
    }
    fprintf(stderr, "usage: launcher serve BINARY RELEASE DATA TMP PORT | provision BINARY DATA TMP HOOKS MIGRATIONS\n");
    return 125;
}
