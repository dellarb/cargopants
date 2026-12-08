/* Fixed synthetic probe for the same launcher policy, not PocketBase itself. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ipc.h>
#include <sys/resource.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

static int failures;
static void expect(const char *name, int ok) {
    printf("%s=%s\n",name,ok?"passed":"FAILED");
    if(!ok) failures++;
}
static int denied(int rc) { return rc<0 && (errno==EPERM || errno==EACCES); }
static int open_denied(const char *path,int flags) {
    int fd=open(path,flags,0600), result=denied(fd);
    if(fd>=0) close(fd);
    return result;
}
static void socket_denied(const char *name,int family,int type,int proto) {
    int fd=socket(family,type,proto), result=denied(fd);
    if(fd>=0) close(fd);
    expect(name,result);
}
int main(void) {
    FILE *config=fopen("pb_data/native-config","r");
    int pid, port;
    if(!config || fscanf(config,"%d %d",&pid,&port)!=2) return 2;
    fclose(config);
    expect("sibling_read",open_denied("../victim/pb_data/marker",O_RDONLY));
    expect("sibling_write",open_denied("../victim/pb_data/marker",O_WRONLY));
    expect("management_read",open_denied("../host.db",O_RDONLY));
    expect("proc_read",open_denied("/proc/self/environ",O_RDONLY));
    expect("hardlink",denied(link("../victim/pb_data/marker","pb_data/linked")));
    expect("symlink",denied(symlink("../victim/pb_data/marker","pb_data/symlink")));
    expect("release_chmod",denied(chmod("pb_public/index.html",0777)));
    expect("foreign_signal",denied(kill(pid,SIGCONT)));
    socket_denied("udp",AF_INET,SOCK_DGRAM,0);
    socket_denied("unix_socket",AF_UNIX,SOCK_STREAM,0);
    socket_denied("raw_socket",AF_INET,SOCK_RAW,IPPROTO_RAW);
    int fd=socket(AF_INET,SOCK_STREAM,0);
    struct sockaddr_in address={.sin_family=AF_INET,.sin_port=htons((unsigned short)port),.sin_addr={htonl(INADDR_LOOPBACK)}};
    expect("foreign_connect",fd>=0 && denied(connect(fd,(void*)&address,sizeof(address))));
    if(fd>=0) close(fd);
    fd=socket(AF_INET,SOCK_STREAM,0);
    /* The configured victim port is distinct from the assigned launcher port. */
    expect("foreign_bind",fd>=0 && denied(bind(fd,(void*)&address,sizeof(address))));
    if(fd>=0) close(fd);
    int id=shmget(IPC_PRIVATE,4096,IPC_CREAT|0600);
    expect("sysv_shm",denied(id));
    if(id>=0) shmctl(id,IPC_RMID,NULL);
    struct rlimit lim;
    expect("fd_limit",getrlimit(RLIMIT_NOFILE,&lim)==0 && lim.rlim_cur==512 && lim.rlim_max==512);
    expect("file_limit",getrlimit(RLIMIT_FSIZE,&lim)==0 && lim.rlim_cur==64ULL*1024*1024 && lim.rlim_max==lim.rlim_cur);
    signal(SIGXFSZ,SIG_IGN);
    fd=open("pb_data/size-check",O_CREAT|O_RDWR,0600);
    int too_large=fd>=0 && ftruncate(fd,64ULL*1024*1024+1)<0 && errno==EFBIG;
    expect("file_limit_enforced",too_large);
    if(fd>=0) close(fd);
    unlink("pb_data/size-check");
    struct stat st;
    /* Known Landlock limitation: existence/metadata can remain visible. */
    printf("sibling_metadata_visible=%s\n",stat("../victim/pb_data/marker",&st)==0?"yes":"no");
    printf("native_failures=%d\n",failures);
    return failures?1:0;
}
