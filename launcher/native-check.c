/* Test helper only (built in the test image target). Runs under the exact launcher policy in
 * place of PocketBase and probes it with fixed targets read from <tmp>/native-config:
 *   "<supervisor pid> <foreign port> <sibling file> <platform db> <release file>"
 * `serve` mode is detected from argv ("serve ... --dir=DATA"), `provision` mode from "migrate". */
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
    char sibling[2048], platform_db[2048], release_file[2048];
    if (!config || fscanf(config, "%d %d %2047s %2047s %2047s", &pid, &port, sibling, platform_db, release_file) != 5) return 2;
    fclose(config);
    expect("sibling_read", open_denied(sibling, O_RDONLY));
    expect("sibling_write", open_denied(sibling, O_WRONLY));
    expect("platform_db_read", open_denied(platform_db, O_RDONLY));
    expect("proc_read", open_denied("/proc/self/environ", O_RDONLY));
    expect("hardlink", denied(link(sibling, "linked")));
    expect("symlink", denied(symlink(sibling, "symlink")));
    expect("foreign_signal", denied(kill(pid, SIGCONT)));
    socket_denied("udp", AF_INET, SOCK_DGRAM, 0);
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
