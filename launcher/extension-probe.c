/* Test helper only (built in the test image target). Runs in place of an extension worker under the
 * exact `launcher extension` policy (D95) and answers fixed probes read from stdin, one per line:
 *   id | caps | env | cwd | fds | rlimits | fork | net | open PATH | list PATH | write PATH |
 *   fill PATH | proc PID | sleep SECONDS | alloc MIB | spin
 * Every answer is one `name=value` line on stdout. It reports facts and never decides anything:
 * the e2e test asserts on them. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <grp.h>
#include <netinet/in.h>
#include <linux/capability.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

static const char *err(int rc) { return rc >= 0 ? "ok" : strerror(errno); }

/* Landlock correctly hides /proc. Query the kernel directly in both modes. */
static void capabilities(void) {
    struct __user_cap_header_struct h = { .version = _LINUX_CAPABILITY_VERSION_3 };
    struct __user_cap_data_struct d[2];
    if (syscall(SYS_capget, &h, d)) exit(2);
    unsigned long long ambient = 0;
    for (int i = 0; i < 64; i++) {
        int bit = prctl(PR_CAP_AMBIENT, PR_CAP_AMBIENT_IS_SET, i, 0, 0);
        if (bit < 0 && errno == EINVAL && i > CAP_LAST_CAP) break;
        if (bit < 0) exit(2);
        if (bit) ambient |= 1ULL << i;
    }
    printf("CapInh=%08x%08x\n", d[1].inheritable, d[0].inheritable);
    printf("CapPrm=%08x%08x\n", d[1].permitted, d[0].permitted);
    printf("CapEff=%08x%08x\n", d[1].effective, d[0].effective);
    printf("CapAmb=%llx\n", ambient);
    printf("NoNewPrivs=%d\n", prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0));
    printf("Seccomp=%d\n", prctl(PR_GET_SECCOMP, 0, 0, 0, 0));
}

int main(void) {
    char line[4096];
    setvbuf(stdout, NULL, _IOLBF, 0);
    while (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\n")] = 0;
        char *arg = strchr(line, ' ');
        if (arg) *arg++ = 0;
        if (!strcmp(line, "id")) {
            gid_t groups[8];
            int ng = getgroups(8, groups);
            printf("uid=%u euid=%u gid=%u egid=%u groups=%d\n", getuid(), geteuid(), getgid(), getegid(), ng);
        } else if (!strcmp(line, "caps")) {
            capabilities();
        } else if (!strcmp(line, "env")) {
            int n = 0;
            for (char **e = environ; *e; e++) n++;
            printf("env_count=%d\n", n);
            for (char **e = environ; *e; e++) printf("env=%s\n", *e);
        } else if (!strcmp(line, "cwd")) {
            char buf[512];
            printf("cwd=%s\n", getcwd(buf, sizeof buf) ? buf : "?");
        } else if (!strcmp(line, "fds")) {
            int n = 0;
            // Include descriptors above the reduced RLIMIT_NOFILE too.
            for (int fd = 0; fd < 65536; fd++) {
                if (fcntl(fd, F_GETFD) >= 0) n++;
                else if (errno != EBADF) exit(2);
            }
            printf("fds=%d\n", n);
        } else if (!strcmp(line, "rlimits")) {
            struct rlimit r;
            int ids[] = {RLIMIT_AS, RLIMIT_CPU, RLIMIT_FSIZE, RLIMIT_NOFILE, RLIMIT_NPROC, RLIMIT_CORE};
            const char *names[] = {"as", "cpu", "fsize", "nofile", "nproc", "core"};
            for (int i = 0; i < 6; i++) {
                getrlimit(ids[i], &r);
                printf("rlimit_%s=%llu\n", names[i], (unsigned long long)r.rlim_cur);
            }
        } else if (!strcmp(line, "fork")) {
            pid_t p = fork();
            if (p == 0) _exit(0);
            if (p > 0) waitpid(p, NULL, 0);
            printf("fork=%s\n", err((int)p));
        } else if (!strcmp(line, "net")) {
            int a = socket(AF_INET, SOCK_STREAM, 0);
            printf("socket_inet=%s\n", err(a));
            int u = socket(AF_UNIX, SOCK_STREAM, 0);
            printf("socket_unix=%s\n", err(u));
            int p[2];
            printf("socketpair=%s\n", err(socketpair(AF_UNIX, SOCK_STREAM, 0, p)));
            int d = socket(AF_INET, SOCK_DGRAM, 0);
            printf("socket_udp=%s\n", err(d));
        } else if (!strcmp(line, "open") && arg) {
            int fd = open(arg, O_RDONLY);
            printf("open=%s\n", err(fd));
            if (fd >= 0) close(fd);
        } else if (!strcmp(line, "list") && arg) {
            DIR *d = opendir(arg);
            printf("list=%s\n", d ? "ok" : strerror(errno));
            if (d) closedir(d);
        } else if (!strcmp(line, "write") && arg) {
            int fd = open(arg, O_WRONLY | O_CREAT | O_EXCL, 0600);
            printf("write=%s\n", err(fd));
            if (fd >= 0) { close(fd); unlink(arg); }
        } else if (!strcmp(line, "fill") && arg) {
            /* One byte of data: RLIMIT_FSIZE 0 must refuse it (EFBIG) instead of ending the probe. */
            signal(SIGXFSZ, SIG_IGN);
            int fd = open(arg, O_WRONLY | O_CREAT | O_EXCL, 0600);
            ssize_t n = fd >= 0 ? write(fd, "x", 1) : -1;
            printf("fill=%s\n", n == 1 ? "ok" : strerror(errno));
            if (fd >= 0) { close(fd); unlink(arg); }
        } else if (!strcmp(line, "proc") && arg) {
            char path[128];
            snprintf(path, sizeof path, "/proc/%s/environ", arg);
            int fd = open(path, O_RDONLY);
            printf("proc_environ=%s\n", err(fd));
            if (fd >= 0) close(fd);
        } else if (!strcmp(line, "sleep") && arg) {
            sleep((unsigned)atoi(arg));
            printf("slept=1\n");
        } else if (!strcmp(line, "alloc") && arg) {
            size_t n = (size_t)atoi(arg) << 20;
            void *m = malloc(n);
            if (m) memset(m, 1, n);
            printf("alloc=%s\n", m ? "ok" : "ENOMEM");
        } else if (!strcmp(line, "spin")) {
            for (volatile unsigned long i = 0;; i++) {}
        } else {
            printf("unknown=%s\n", line);
        }
    }
    return 0;
}
