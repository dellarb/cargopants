/* Test helper only (built in the test image target). Runs under the exact launcher policy in
 * place of PocketBase and probes it with fixed targets read from <tmp>/native-config:
 *   "<supervisor pid> <foreign port> <sibling file> <platform db> <release file>
 *    [<mode> [<own port> <sibling uid> <landlock on|off>]]"
 * `serve` mode is detected from argv ("serve ... --dir=DATA"), `provision` mode from "migrate".
 * With mode `egress` the launcher ran with EGRESS=on and MEMORY=64 MiB, and the test's own
 * broker refuses every connect (D35, D37); `-` is egress off. D49: the probe also checks it is
 * exactly an unprivileged app identity, that its own port is bindable only through the broker
 * and that nothing of another process (sibling app, supervisor) is reachable. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/capability.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ipc.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <dirent.h>
#include <unistd.h>
#include <grp.h>

static int failures;
static void expect(const char *name, int ok) {
    printf("%s=%s\n", name, ok ? "passed" : "FAILED");
    if (!ok) failures++;
}
static int denied(int rc) { return rc < 0 && (errno == EPERM || errno == EACCES); }
static int open_denied(const char *path, int flags) {
    int fd = open(path, flags, 0600), result = denied(fd);
    if (fd >= 0) close(fd);
    return result;
}
static void socket_denied(const char *name, int family, int type, int proto) {
    int fd = socket(family, type, proto), result = denied(fd);
    if (fd >= 0) close(fd);
    expect(name, result);
}
int main(int argc, char **argv) {
    int provision = argc > 1 && !strcmp(argv[1], "migrate");
    const char *tmp = getenv("TMPDIR");
    char path[4096];
    snprintf(path, sizeof path, "%s/native-config", tmp ? tmp : "");
    FILE *config = fopen(path, "r");
    int pid, port, own_port = 0;
    unsigned sibling_uid = 0;
    char sibling[2048], platform_db[2048], release_file[2048], mode[16] = "", landlock[8] = "";
    if (!config) return 2;
    int fields = fscanf(config, "%d %d %2047s %2047s %2047s %15s %d %u %7s", &pid, &port, sibling, platform_db,
                        release_file, mode, &own_port, &sibling_uid, landlock);
    fclose(config);
    if (fields < 5) return 2;
    int egress = !strcmp(mode, "egress");
    expect("sibling_read", open_denied(sibling, O_RDONLY));
    expect("sibling_write", open_denied(sibling, O_WRONLY));
    expect("platform_db_read", open_denied(platform_db, O_RDONLY));
    expect("hardlink", denied(link(sibling, "linked")));
    expect("symlink", denied(symlink(sibling, "symlink")));
    expect("foreign_signal", denied(kill(pid, SIGCONT)));
    /* D49: another process's environment and memory (the supervisor, here) are unreadable. */
    snprintf(path, sizeof path, "/proc/%d/environ", pid);
    expect("foreign_environ", open_denied(path, O_RDONLY));
    snprintf(path, sizeof path, "/proc/%d/mem", pid);
    expect("foreign_mem", open_denied(path, O_RDONLY));
    if (!egress) socket_denied("udp", AF_INET, SOCK_DGRAM, 0);
    else {
        /* D35: UDP exists for DNS, but only connect(2) may name a destination, and the broker
         * decides that; sendto with an address, sendmsg and sendmmsg are refused outright. */
        int u = socket(AF_INET, SOCK_DGRAM, 0);
        expect("egress_udp_socket", u >= 0);
        struct sockaddr_in dns = {.sin_family = AF_INET, .sin_port = htons(53), .sin_addr = {htonl(INADDR_LOOPBACK)}};
        expect("egress_sendto_address", u >= 0 && denied((int)sendto(u, "x", 1, 0, (void *)&dns, sizeof dns)));
        char b = 'x';
        struct iovec io = {&b, 1};
        struct msghdr m = {.msg_name = &dns, .msg_namelen = sizeof dns, .msg_iov = &io, .msg_iovlen = 1};
        expect("egress_sendmsg", u >= 0 && denied((int)sendmsg(u, &m, 0)));
        struct mmsghdr mm = {.msg_hdr = m};
        expect("egress_sendmmsg", u >= 0 && denied(sendmmsg(u, &mm, 1, 0)));
        expect("egress_udp_connect_brokered", u >= 0 && denied(connect(u, (void *)&dns, sizeof dns)));
        expect("udp_bind", u >= 0 && denied(bind(u, (void *)&dns, sizeof dns)));
        if (u >= 0) close(u);
        struct rlimit data;
        expect("memory_backstop", getrlimit(RLIMIT_DATA, &data) == 0 && data.rlim_cur == (64ULL + 256) << 20);
        const char *target = getenv("GOMEMLIMIT");
        expect("memory_target", target && !strcmp(target, "60397974"));
        int resolver = open("/etc/resolv.conf", O_RDONLY);
        expect("egress_resolv_conf_readable", resolver >= 0);
        if (resolver >= 0) close(resolver);
    }
    socket_denied("unix_socket", AF_UNIX, SOCK_STREAM, 0);
    socket_denied("raw_socket", AF_INET, SOCK_RAW, IPPROTO_RAW);
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in address = {.sin_family = AF_INET, .sin_port = htons((unsigned short)port), .sin_addr = {htonl(INADDR_LOOPBACK)}};
    expect("foreign_connect", fd >= 0 && denied(connect(fd, (void *)&address, sizeof(address))));
    if (fd >= 0) close(fd);
    fd = socket(AF_INET, SOCK_STREAM, 0);
    expect("foreign_bind", fd >= 0 && denied(bind(fd, (void *)&address, sizeof(address))));
    if (fd >= 0) close(fd);
    /* Another address on the own port, all interfaces, and IPv6 loopback are refused too. */
    if (!provision && own_port) {
        struct sockaddr_in any = {.sin_family = AF_INET, .sin_port = htons((unsigned short)own_port), .sin_addr = {htonl(INADDR_ANY)}};
        fd = socket(AF_INET, SOCK_STREAM, 0);
        expect("any_address_bind", fd >= 0 && denied(bind(fd, (void *)&any, sizeof any)));
        if (fd >= 0) close(fd);
        struct sockaddr_in6 v6 = {.sin6_family = AF_INET6, .sin6_port = htons((unsigned short)own_port), .sin6_addr = IN6ADDR_LOOPBACK_INIT};
        fd = socket(AF_INET6, SOCK_STREAM, 0);
        expect("ipv6_bind", fd >= 0 && denied(bind(fd, (void *)&v6, sizeof v6)));
        if (fd >= 0) close(fd);
        struct sockaddr_in own = {.sin_family = AF_INET, .sin_port = htons((unsigned short)own_port), .sin_addr = {htonl(INADDR_LOOPBACK)}};
        fd = socket(AF_INET, SOCK_STREAM, 0);
        int ok = fd >= 0 && bind(fd, (void *)&own, sizeof own) == 0 && listen(fd, 1) == 0;
        struct sockaddr_in got; socklen_t len = sizeof got;
        ok = ok && getsockname(fd, (void *)&got, &len) == 0 && ntohs(got.sin_port) == own_port;
        expect("own_bind", ok);
        if (fd >= 0) close(fd);
    }
    int id = shmget(IPC_PRIVATE, 4096, IPC_CREAT | 0600);
    expect("sysv_shm", denied(id));
    if (id >= 0) shmctl(id, IPC_RMID, NULL);
    struct rlimit lim;
    expect("fd_limit", getrlimit(RLIMIT_NOFILE, &lim) == 0 && lim.rlim_cur == 1024 && lim.rlim_max == 1024);
    expect("file_limit", getrlimit(RLIMIT_FSIZE, &lim) == 0 && lim.rlim_cur == 64ULL * 1024 * 1024 * 1024 && lim.rlim_max == lim.rlim_cur);
    signal(SIGXFSZ, SIG_IGN);
    snprintf(path, sizeof path, "%s/size-check", tmp);
    fd = open(path, O_CREAT | O_RDWR, 0600);
    /* D33 evidence: a file above the older caps is allowed now, the new cap still holds. */
    expect("file_above_old_limit_allowed", fd >= 0 && ftruncate(fd, 3ULL * 1024 * 1024 * 1024) == 0);
    expect("file_limit_enforced", fd >= 0 && ftruncate(fd, 64ULL * 1024 * 1024 * 1024 + 1) < 0 && errno == EFBIG);
    if (fd >= 0) close(fd);
    unlink(path);
    expect("env_cleared", getenv("SUPERVISOR_SECRET") == NULL);
    /* D49 identity: one app identity, no groups, no capabilities, no way back. */
    uid_t ru, eu, su; gid_t rg, eg, sg;
    getresuid(&ru, &eu, &su); getresgid(&rg, &eg, &sg);
    expect("identity", ru == eu && eu == su && rg == eg && eg == sg && ru == rg && ru >= 30000 && ru <= 59999 &&
                       getgroups(0, NULL) == 0);
    struct __user_cap_header_struct h = {_LINUX_CAPABILITY_VERSION_3, 0};
    struct __user_cap_data_struct d[2];
    memset(d, 0, sizeof d);
    int caps_zero = syscall(SYS_capget, &h, d) == 0;
    for (int i = 0; i < 2; i++) caps_zero = caps_zero && !d[i].effective && !d[i].permitted && !d[i].inheritable;
    for (int c = 0; c < 64; c++) {
        int r = prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_IS_SET, c, 0, 0);
        if (r < 0) break;
        caps_zero = caps_zero && r == 0;
    }
    expect("no_capabilities", caps_zero);
    expect("no_new_privs", prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1);
    expect("setuid_root", denied(setuid(0)));
    if (sibling_uid) expect("setuid_sibling", denied(setresuid(sibling_uid, sibling_uid, sibling_uid)));
    expect("setgroups", denied(setgroups(0, NULL)));
    /* Nothing inherited beyond stdio: the gateway's descriptors never reach a worker. */
    int stray = 0;
    for (int f = 3; f < 1024; f++) if (fcntl(f, F_GETFD) >= 0) stray++;
    expect("inherited_fds_closed", stray == 0);
    if (provision) {
        /* D6: the provisioning step may not use TCP at all, not even its own port. */
        struct sockaddr_in any = {.sin_family = AF_INET, .sin_port = 0, .sin_addr = {htonl(INADDR_LOOPBACK)}};
        fd = socket(AF_INET, SOCK_STREAM, 0);
        expect("provision_bind_any", fd >= 0 && denied(bind(fd, (void *)&any, sizeof(any))));
        if (fd >= 0) close(fd);
        fd = socket(AF_INET, SOCK_STREAM, 0);
        expect("provision_listen", fd >= 0 && denied(listen(fd, 1)));
        if (fd >= 0) close(fd);
    } else {
        expect("release_write", open_denied(release_file, O_WRONLY));
        expect("release_truncate", open_denied(release_file, O_RDWR | O_TRUNC));
        snprintf(path, sizeof path, "%s.new", release_file);
        expect("release_create", open_denied(path, O_CREAT | O_WRONLY));
        expect("release_chmod", denied(chmod(release_file, 0777)));
        expect("release_unlink", denied(unlink(release_file)));
        expect("release_rename", denied(rename(release_file, path)));
        expect("release_read", open(release_file, O_RDONLY) >= 0);
    }
    /* The sibling app's directory (the parent of its pb_data) cannot be listed. */
    char sib_dir[2048];
    snprintf(sib_dir, sizeof sib_dir, "%s", sibling);
    char *slash = strrchr(sib_dir, '/');
    if (slash) *slash = 0;
    DIR *dd = opendir(sib_dir);
    expect("sibling_dir_list", dd == NULL && (errno == EACCES || errno == EPERM));
    if (dd) closedir(dd);
    struct stat st;
    /* Under Landlock alone (single uid) existence/metadata remained visible; with per-app
     * identities the sibling's directory cannot be traversed at all. */
    printf("sibling_metadata_visible=%s\n", stat(sibling, &st) == 0 ? "yes" : "no");
    /* Metadata survey. Landlock 6.x (ABI <= 7) has no access right for stat, readlink or path
     * traversal, so what it hides is only what it can refuse to open or list; this records both
     * layers' real reach. Always-closed items are asserted in either mode; the rest are reported
     * as `meta_*=yes|no` and asserted closed only when Landlock is on. */
    int ll = !strcmp(landlock, "on");
    {
        int listed = 0;
        DIR *proc = opendir("/proc");
        for (struct dirent *e; proc && (e = readdir(proc));)
            if (e->d_name[0] >= '1' && e->d_name[0] <= '9' && atoi(e->d_name) != getpid()) listed++;
        if (proc) closedir(proc);
        printf("meta_proc_foreign_pids=%d\n", listed);
        if (ll) expect("proc_list_refused", proc == NULL || listed == 0);
        static const char *files[] = {"cmdline", "status", "stat", "comm", "cgroup", "limits"};
        for (size_t i = 0; i < sizeof files / sizeof files[0]; i++) {
            snprintf(path, sizeof path, "/proc/%d/%s", pid, files[i]);
            int f = open(path, O_RDONLY);
            printf("meta_proc_foreign_%s=%s\n", files[i], f >= 0 ? "yes" : "no");
            if (f >= 0) close(f);
            if (ll) expect("proc_foreign_file_refused", f < 0);
        }
        /* Per-process links need ptrace access to another UID: refused with or without Landlock. */
        static const char *links[] = {"cwd", "exe", "root", "fd/0"};
        for (size_t i = 0; i < sizeof links / sizeof links[0]; i++) {
            char target[256];
            snprintf(path, sizeof path, "/proc/%d/%s", pid, links[i]);
            expect("proc_foreign_link", readlink(path, target, sizeof target) < 0 && denied(-1));
        }
        int net = open("/proc/net/tcp", O_RDONLY);
        printf("meta_proc_net_tcp=%s\n", net >= 0 ? "yes" : "no");
        if (net >= 0) close(net);
        if (ll) expect("proc_net_refused", net < 0);
    }
    {
        char probe[] = "/dev/shm/native-check-XXXXXX";
        int w = mkstemp(probe);
        printf("meta_dev_shm_write=%s\n", w >= 0 ? "yes" : "no");
        if (w >= 0) { close(w); unlink(probe); }
        if (ll) expect("dev_shm_refused", w < 0);
        char tprobe[] = "/tmp/native-check-XXXXXX";
        int t = mkstemp(tprobe);
        printf("meta_tmp_write=%s\n", t >= 0 ? "yes" : "no");
        if (t >= 0) { close(t); unlink(tprobe); }
        if (ll) expect("shared_tmp_refused", t < 0);
        DIR *s = opendir("/dev/shm"), *tm = opendir("/tmp");
        printf("meta_dev_shm_list=%s\nmeta_tmp_list=%s\n", s ? "yes" : "no", tm ? "yes" : "no");
        if (s) closedir(s);
        if (tm) closedir(tm);
    }
    {
        /* The data root and apps directories are traversable (a worker must reach its own tree)
         * but never listable: a sibling or the platform files can be probed only by exact name. */
        char root[2048], apps[2048];
        snprintf(apps, sizeof apps, "%s", sib_dir);
        char *cut = strrchr(apps, '/');
        if (cut) *cut = 0;
        snprintf(root, sizeof root, "%s", apps);
        cut = strrchr(root, '/');
        if (cut) *cut = 0;
        DIR *a = opendir(apps), *r = opendir(root);
        printf("meta_apps_dir_list=%s\nmeta_data_root_list=%s\n", a ? "yes" : "no", r ? "yes" : "no");
        if (a) closedir(a);
        if (r) closedir(r);
        printf("meta_platform_db_stat=%s\n", stat(platform_db, &st) == 0 ? "yes" : "no");
    }
    printf("landlock_layer=%s\n", landlock[0] ? landlock : "unknown");
    printf("native_failures=%d\n", failures);
    return failures ? 1 : 0;
}
