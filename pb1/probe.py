#!/usr/bin/env python3
"""PB1 synthetic, local HTTP compatibility/isolation test. No production data."""
import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import statistics
import subprocess
import tempfile
import time
import urllib.request
import urllib.error

FIXTURE = Path(__file__).resolve().parent / "fixtures"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))
EMAIL = "pb1@example.invalid"
PASSWORD = "fixture-password-123456"

def request(port, path, method="GET", body=None, token=None, expected=200):
    headers = {"Content-Type":"application/json"}
    if token: headers["Authorization"] = token
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}",data,headers,method=method)
    try:
        with HTTP.open(req,timeout=5) as r:
            status, raw = r.status,r.read()
    except urllib.error.HTTPError as r:
        status,raw = r.code,r.read()
    if status != expected:
        raise RuntimeError(f"{method} {path}: expected {expected}, got {status}: {raw[:500]!r}")
    try: return json.loads(raw)
    except (ValueError, UnicodeError): return raw.decode()

def ports(n):
    with __import__("contextlib").ExitStack() as stack:
        sockets=[stack.enter_context(socket.socket()) for _ in range(n)]
        for sock in sockets: sock.bind(("127.0.0.1",0))
        return [sock.getsockname()[1] for sock in sockets]

def rss(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    return int(next(l.split()[1] for l in status.splitlines() if l.startswith("VmRSS:")))

def p95(values):
    return round(sorted(values)[(95*len(values)+99)//100-1],3)

def fixture(root, sibling, sibling_port):
    shutil.copytree(FIXTURE,root)
    (root/"pb_data").mkdir()
    (root/"tmp").mkdir()
    (root/"pb_data"/"marker").write_text("own fixture data")
    # Only fixed test targets, never request-controlled paths or addresses.
    hook = '''
routerAdd("GET","/api/pb1/isolation", (e) => {
    const can = (fn) => { try { fn(); return true; } catch (_) { return false; } };
    return e.json(200, {
        ownRead: can(() => $os.readFile(OWN)),
        ownWrite: can(() => $os.writeFile(OWN_WRITE,"ok",384)),
        siblingRead: can(() => $os.readFile(SIBLING)),
        siblingWrite: can(() => $os.writeFile(SIBLING_WRITE,"unexpected",384)),
        releaseWrite: can(() => $os.writeFile(RELEASE,"unexpected",384)),
        procRead: can(() => $os.readFile("/proc/self/environ")),
        command: can(() => $os.cmd("/bin/true").run()),
        siblingHttp: can(() => $http.send({url:URL,method:"GET",timeout:2})),
        inheritedSecret: $os.getenv("PB1_SUPERVISOR_SECRET") !== ""
    });
});
'''
    values={"OWN":root/"pb_data"/"marker","OWN_WRITE":root/"pb_data"/"own-write",
            "SIBLING":sibling/"pb_data"/"marker","SIBLING_WRITE":sibling/"pb_data"/"cross-write",
            "RELEASE":root/"pb_public"/"cross-write","URL":f"http://127.0.0.1:{sibling_port}/api/health"}
    for key in sorted(values,key=len,reverse=True):
        hook=hook.replace(key,json.dumps(str(values[key])))
    (root/"pb_hooks"/"isolation.pb.js").write_text(hook)

def start(binary, launcher, root, port, log):
    args=[str(binary),"serve",f"--http=127.0.0.1:{port}",f"--dir={root/'pb_data'}",
          f"--hooksDir={root/'pb_hooks'}",f"--migrationsDir={root/'pb_migrations'}",
          f"--publicDir={root/'pb_public'}","--hooksWatch=false","--automigrate=false"]
    if launcher:
        args=[str(launcher),str(binary),str(root),str(root/"pb_data"),str(root/"tmp"),str(port),
              str(root/"pb_hooks"),str(root/"pb_migrations")]
    env={**os.environ,"PB1_SUPERVISOR_SECRET":"synthetic-secret","GOMAXPROCS":"2",
         "HOME":str(root/"tmp"),"TMPDIR":str(root/"tmp")}
    start=time.perf_counter()
    proc=subprocess.Popen(args,cwd=root,env=env,stdin=subprocess.DEVNULL,stdout=log,stderr=log,close_fds=True)
    try:
        while time.perf_counter()-start<20:
            if proc.poll() is not None: raise RuntimeError(f"PocketBase exited {proc.returncode}")
            try:
                request(port,"/api/health")
                return proc,(time.perf_counter()-start)*1000
            except (OSError,RuntimeError):
                time.sleep(.01)
        raise TimeoutError("PocketBase readiness")
    except BaseException:
        stop(proc)
        raise

def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()

def main():
    p=argparse.ArgumentParser()
    p.add_argument("binary",type=Path)
    p.add_argument("--launcher",type=Path)
    p.add_argument("--root",type=Path,default=Path("/data"))
    p.add_argument("--output",type=Path)
    args=p.parse_args()
    binary=args.binary.resolve()
    launcher=args.launcher.resolve() if args.launcher else None
    args.root.mkdir(parents=True,exist_ok=True)
    workers=[]
    with tempfile.TemporaryDirectory(prefix="pb1-",dir=args.root.resolve()) as d:
        root=Path(d); apps=[root/"alpha",root/"beta"]; pp=ports(2)
        for i in range(2): fixture(apps[i],apps[1-i],pp[1-i])
        report={"architecture":platform.machine(),"kernel":platform.release(),"sandbox":bool(launcher),
                "binary_bytes":binary.stat().st_size,"cold_health_ms":[],"rss_kib":[]}
        if launcher:
            report["landlock_abi"]=int(subprocess.check_output([str(launcher),"--abi"],text=True))
        logs=[]
        try:
            tokens=[]
            for i in range(2):
                log=(root/f"app-{i}.log").open("w+b"); logs.append(log)
                proc,ms=start(binary,launcher,apps[i],pp[i],log)
                workers.append(proc); report["cold_health_ms"].append(round(ms,3))
                assert "Vanilla PocketBase frontend" in request(pp[i],"/")
                assert request(pp[i],"/api/pb1/hello")["message"]=="native PocketBase hook"
                request(pp[i],"/api/collections/members/records","POST",
                    {"email":EMAIL,"password":PASSWORD,"passwordConfirm":PASSWORD})
                auth=request(pp[i],"/api/collections/members/auth-with-password","POST",
                    {"identity":EMAIL,"password":PASSWORD})
                token=auth["token"]; tokens.append(token)
                request(pp[i],"/api/collections/tasks/records","POST",{"title":apps[i].name},token)
                report["rss_kib"].append(rss(proc.pid))
            for i in range(2):
                result=request(pp[i],"/api/collections/tasks/records",token=tokens[i])
                assert [x["title"] for x in result["items"]]==[apps[i].name],result
                # A token from another independently initialized app must not grant access.
                try:
                    other=request(pp[i],"/api/collections/tasks/records",token=tokens[1-i])
                    assert not other["items"],other
                except RuntimeError as error:
                    if "got 401:" not in str(error) and "got 403:" not in str(error): raise
            outcome=request(pp[0],"/api/pb1/isolation")
            report["isolation_hook"]=outcome
            assert outcome["ownRead"] and outcome["ownWrite"],outcome
            if launcher:
                denied=["siblingRead","siblingWrite","releaseWrite","procRead","command","siblingHttp","inheritedSecret"]
                assert all(outcome[k] is False for k in denied),outcome
                assert not (apps[1]/"pb_data"/"cross-write").exists()
                assert not (apps[0]/"pb_public"/"cross-write").exists()
            else:
                # Positive controls prove tests target real capabilities, not missing files.
                assert outcome["siblingRead"] and outcome["siblingWrite"] and outcome["releaseWrite"] and outcome["siblingHttp"] and outcome["inheritedSecret"],outcome
            samples=[]
            for _ in range(100):
                t=time.perf_counter()
                request(pp[0],"/api/collections/tasks/records",token=tokens[0])
                samples.append((time.perf_counter()-t)*1000)
            report["warm_http_ms"]={"n":len(samples),"median":round(statistics.median(samples),3),"p95":p95(samples)}
            # Demonstrate restart retains data. The same stock binary/app layout is used in both modes.
            stop(workers[0]); proc,ms=start(binary,launcher,apps[0],pp[0],logs[0]); workers[0]=proc
            assert request(pp[0],"/api/collections/tasks/records",token=tokens[0])["items"][0]["title"]=="alpha"
            assert request(pp[1],"/api/collections/tasks/records",token=tokens[1])["items"][0]["title"]=="beta"
            report["restart_preserved_data"]=True
            report["passed"]=True
            print(json.dumps(report,indent=2),flush=True)
            if args.output: args.output.write_text(json.dumps(report,indent=2)+"\n")
        except BaseException:
            print("PB1 partial evidence:",json.dumps(report),flush=True)
            for log in logs:
                log.flush(); log.seek(0)
                print(log.read()[-16000:].decode(errors="replace"),flush=True)
            raise
        finally:
            for proc in workers: stop(proc)
            for log in logs: log.close()

if __name__=="__main__": main()
