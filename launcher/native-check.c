/* Test helper only (built in the test image target). Runs under the exact launcher policy in
 * place of PocketBase and probes it with fixed targets read from <tmp>/native-config:
 *   "<supervisor pid> <foreign port> <sibling file> <platform db> <release file> [egress]"
 * `serve` mode is detected from argv ("serve ... --dir=DATA"), `provision` mode from "migrate".
 * With the optional `egress` token the launcher ran with EGRESS=on and MEMORY=64 MiB, and the
 * test's own broker refuses every connect (D35, D37). */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ipc.h>
#include <sys/resource.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <sys/stat.h>
#include <unistd.h>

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
    int pid, port;
    char sibling[2048], platform_db[2048], release_file[2048], mode[16] = "";
    if (!config || fscanf(config, "%d %d %2047s %2047s %2047s %15s", &pid, &port, sibling, platform_db, release_file, mode) < 5) return 2;
    fclose(config);
    int egress = !strcmp(mode, "egress");
    expect("sibling_read", open_denied(sibling, O_RDONLY));
    expect("sibling_write", open_denied(sibling, O_WRONLY));
    expect("platform_db_read", open_denied(platform_db, O_RDONLY));
    expect("proc_read", open_denied("/proc/self/environ", O_RDONLY));
    expect("hardlink", denied(link(sibling, "linked")));
    expect("symlink", denied(symlink(sibling, "symlink")));
    expect("foreign_signal", denied(kill(pid, SIGCONT)));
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
        if (u >= 0) close(u);
        struct rlimit data;
        expect("memory_backstop", getrlimit(RLIMIT_DATA, &data) == 0 && data.rlim_cur == (64ULL + 256) << 20);
        const char *target = getenv("GOMEMLIMIT");
        expect("memory_target", target && !strcmp(target, "60397974"));
        expect("egress_resolv_conf_readable", open("/etc/resolv.conf", O_RDONLY) >= 0);
    }
    /* oom_score_adj is checked from outside: Landlock hides /proc/self from the worker. */
    socket_denied("unix_socket", AF_UNIX, SOCK_STREAM, 0);
    socket_denied("raw_socket", AF_INET, SOCK_RAW, IPPROTO_RAW);
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in address = {.sin_family = AF_INET, .sin_port = htons((unsigned short)port), .sin_addr = {htonl(INADDR_LOOPBACK)}};
    expect("foreign_connect", fd >= 0 && denied(connect(fd, (void *)&address, sizeof(address))));
    if (fd >= 0) close(fd);
    fd = socket(AF_INET, SOCK_STREAM, 0);
    expect("foreign_bind", fd >= 0 && denied(bind(fd, (void *)&address, sizeof(address))));
    if (fd >= 0) close(fd);
    int id = shmget(IPC_PRIVATE, 4096, IPC_CREAT | 0600);
    expect("sysv_shm", denied(id));
    if (id >= 0) shmctl(id, IPC_RMID, NULL);
    struct rlimit lim;
    expect("fd_limit", getrlimit(RLIMIT_NOFILE, &lim) == 0 && lim.rlim_cur == 512 && lim.rlim_max == 512);
    expect("file_limit", getrlimit(RLIMIT_FSIZE, &lim) == 0 && lim.rlim_cur == 2ULL * 1024 * 1024 * 1024 && lim.rlim_max == lim.rlim_cur);
    signal(SIGXFSZ, SIG_IGN);
    snprintf(path, sizeof path, "%s/size-check", tmp);
    fd = open(path, O_CREAT | O_RDWR, 0600);
    /* D33 evidence: a file above the old 64 MiB cap is allowed now, the new cap still holds. */
    expect("file_above_old_limit_allowed", fd >= 0 && ftruncate(fd, 256ULL * 1024 * 1024) == 0);
    expect("file_limit_enforced", fd >= 0 && ftruncate(fd, 2ULL * 1024 * 1024 * 1024 + 1) < 0 && errno == EFBIG);
    if (fd >= 0) close(fd);
    unlink(path);
    expect("env_cleared", getenv("SUPERVISOR_SECRET") == NULL);
    if (provision) {
        /* D6: the provisioning step may not use TCP at all, not even its own port. */
        struct sockaddr_in any = {.sin_family = AF_INET, .sin_port = 0, .sin_addr = {htonl(INADDR_LOOPBACK)}};
        fd = socket(AF_INET, SOCK_STREAM, 0);
        expect("provision_bind_any", fd >= 0 && denied(bind(fd, (void *)&any, sizeof(any))));
        if (fd >= 0) close(fd);
    } else {
        expect("release_write", open_denied(release_file, O_WRONLY));
        expect("release_truncate", open_denied(release_file, O_RDWR | O_TRUNC));
        snprintf(path, sizeof path, "%s.new", release_file);
        expect("release_create", open_denied(path, O_CREAT | O_WRONLY));
        expect("release_chmod", denied(chmod(release_file, 0777)));
        expect("release_unlink", denied(unlink(release_file)));
        expect("release_read", open(release_file, O_RDONLY) >= 0);
    }
    struct stat st;
    /* Known Landlock limitation: existence/metadata can remain visible. */
    printf("sibling_metadata_visible=%s\n", stat(sibling, &st) == 0 ? "yes" : "no");
    printf("native_failures=%d\n", failures);
    return failures ? 1 : 0;
}
