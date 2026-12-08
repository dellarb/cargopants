#!/usr/bin/env python3
"""Synthetic lifecycle acceptance tests; no public exposure or real user data."""
import concurrent.futures
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
import statistics

FIXTURE=Path(__file__).parent/"fixtures"
BIN="/usr/local/bin/esky-gateway"
PB="/usr/local/bin/pocketbase"
LAUNCHER="/usr/local/bin/esky-launcher"

def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1",0));return s.getsockname()[1]

def wait_for(fn,seconds=12):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        try:
            value=fn()
            if value:return value
        except (OSError,http.client.HTTPException):pass
        time.sleep(.05)
    raise AssertionError("condition timed out")

def children(pid):
    out=set()
    for path in Path(f"/proc/{pid}/task").glob("*/children"):
        try:out.update(map(int,path.read_text().split()))
        except FileNotFoundError:pass
    return sorted(out)

def rss(pid):
    return int(next(x.split()[1] for x in Path(f"/proc/{pid}/status").read_text().splitlines() if x.startswith("VmRSS:")))

def worker(port):
    for p in Path("/proc").iterdir():
        if not p.name.isdecimal():continue
        try:
            args=(p/"cmdline").read_bytes().split(b"\0")
            if args and args[0]==PB.encode() and f"--http=127.0.0.1:{port}".encode() in args:return int(p.name)
        except (OSError,PermissionError):pass
    return None

def req(p,host,path="/api/health",method="GET",payload=None,token=None,expected=200,extra=None):
    c=http.client.HTTPConnection("127.0.0.1",p,timeout=15)
    headers={"Host":host,"Content-Type":"application/json",**(extra or {})}
    if token:headers["Authorization"]=token
    try:
        c.request(method,path,json.dumps(payload).encode() if payload is not None else None,headers)
        r=c.getresponse();raw=r.read()
        assert r.status==expected,(method,host,path,r.status,raw[:500])
        try:return json.loads(raw)
        except ValueError:return raw.decode()
    finally:c.close()

def start(root,p,logs):
    proc=subprocess.Popen([BIN,str(root),PB,LAUNCHER,f"127.0.0.1:{p}"],stdout=logs,stderr=logs)
    try:
        def ready():
            if proc.poll() is not None:raise RuntimeError(f"gateway exit {proc.returncode}")
            req(p,"unknown.test",expected=404);return True
        wait_for(ready);return proc
    except BaseException:
        stop(proc);raise

def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:proc.wait(timeout=15)
        except subprocess.TimeoutExpired:proc.kill();proc.wait()

def config(root,apps):
    (root/"gateway.json").write_text(json.dumps({"idle_seconds":2,"max_active":10,"apps":apps}))

def auth(p,host):
    password="synthetic-password-123456"
    req(p,host,"/api/collections/members/records","POST",
        {"email":"pb2@example.invalid","password":password,"passwordConfirm":password})
    return req(p,host,"/api/collections/members/auth-with-password","POST",
        {"identity":"pb2@example.invalid","password":password})["token"]

def event(r):
    name=None;data=[]
    while True:
        line=r.readline(65536)
        if not line:raise RuntimeError("SSE closed")
        if line in (b"\n",b"\r\n"):
            if data:return name,json.loads(b"\n".join(data))
        elif line.startswith(b"event:"):name=line[6:].strip().decode()
        elif line.startswith(b"data:"):data.append(line[5:].strip())

def main():
    report={}
    with tempfile.TemporaryDirectory(prefix="pb2-",dir="/data") as d:
        root=Path(d);(root/"apps").mkdir();p=port()
        with (root/"gateway.log").open("w+b") as logs:
            proc=None
            try:
                config(root,[])
                proc=start(root,p,logs);report["gateway_zero_rss_kib"]=rss(proc.pid);stop(proc);proc=None
                apps=[]
                for i in range(100):
                    name=f"app-{i}";dir=root/"apps"/name;shutil.copytree(FIXTURE,dir)
                    (dir/"pb_data").mkdir();(dir/"tmp").mkdir()
                    apps.append({"id":name,"host":f"{name}.test","always_on":False})
                config(root,apps)
                proc=start(root,p,logs)
                report["gateway_100_dormant_rss_kib"]=rss(proc.pid)
                assert not children(proc.pid),children(proc.pid)
                report["dormant_workers"]=0
                req(p,"app-100.test",expected=404)
                assert not children(proc.pid)
                t=time.perf_counter()
                with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool:
                    list(pool.map(lambda _:req(p,"app-0.test"),range(12)))
                report["deduplicated_cold_12_ms"]=round((time.perf_counter()-t)*1000,3)
                assert len(children(proc.pid))==1,children(proc.pid)
                pid0=worker(20000);assert pid0
                token=auth(p,"app-0.test")
                record=req(p,"app-0.test","/api/collections/tasks/records","POST",{"title":"alpha"},token)
                token1=auth(p,"app-1.test")
                req(p,"app-1.test","/api/collections/tasks/records","POST",{"title":"beta"},token1)
                assert req(p,"app-0.test","/api/collections/tasks/records",token=token)["items"][0]["title"]=="alpha"
                assert req(p,"app-1.test","/api/collections/tasks/records",token=token1)["items"][0]["title"]=="beta"
                # Preserve a real streaming response for longer than idle timeout.
                c=http.client.HTTPConnection("127.0.0.1",p,timeout=10)
                try:
                    c.request("GET","/api/realtime",headers={"Host":"app-0.test","Accept":"text/event-stream"})
                    stream=c.getresponse();assert stream.status==200
                    name,data=event(stream);assert name=="PB_CONNECT"
                    req(p,"app-0.test","/api/realtime","POST",
                        {"clientId":data["clientId"],"subscriptions":["tasks/*"]},token,expected=204)
                    pid0=worker(20000);assert pid0
                    time.sleep(3)
                    assert worker(20000)==pid0,"SSE worker incorrectly slept"
                    wait_for(lambda:worker(20001) is None)
                    req(p,"app-0.test",f"/api/collections/tasks/records/{record['id']}","PATCH",{"title":"updated"},token)
                    _,data=event(stream);assert data["record"]["title"]=="updated",data
                    report["realtime_survives_idle"]=True
                finally:
                    c.close()
                    if "stream" in locals():stream.close()
                wait_for(lambda:worker(20000) is None)
                assert req(p,"app-0.test","/api/collections/tasks/records",token=token)["items"][0]["title"]=="updated"
                report["sleep_wake_preserved_data"]=True
                pid0=worker(20000);assert pid0
                os.kill(pid0,9)
                # Empty cmdline is not proof of reap. Verify the actual PID
                # disappears, then demand a successful first request.
                wait_for(lambda:not Path(f"/proc/{pid0}").exists())
                assert req(p,"app-0.test","/api/collections/tasks/records",token=token)["items"][0]["title"]=="updated"
                assert worker(20000)!=pid0
                report["crash_recovery"]=True
                # Exercise immediate kill/request interleavings repeatedly.
                # A request genuinely interrupted in flight may return 502;
                # it must not be replayed on an ambiguous upstream error.
                immediate_success=0
                for _ in range(5):
                    old=worker(20000);assert old
                    os.kill(old,9)
                    try:
                        result=req(p,"app-0.test","/api/collections/tasks/records",token=token)
                        assert result["items"][0]["title"]=="updated"
                        immediate_success+=1
                    except AssertionError as e:
                        assert isinstance(e.args[0],tuple) and e.args[0][3] in (502,503),e
                    wait_for(lambda:not Path(f"/proc/{old}").exists())
                    assert req(p,"app-0.test","/api/collections/tasks/records",token=token)["items"][0]["title"]=="updated"
                    assert worker(20000)!=old
                report["immediate_crash_read_successes_of_5"]=immediate_success
                # Keep 10 workers active using SSE, then ensure the 11th is rejected.
                connections=[]
                try:
                    for i in range(10):
                        conn=http.client.HTTPConnection("127.0.0.1",p,timeout=15)
                        connections.append(conn);conn.request("GET","/api/realtime",headers={"Host":f"app-{i}.test"})
                        response=conn.getresponse();assert response.status==200
                        assert event(response)[0]=="PB_CONNECT"
                        # response references are retained by the connection list separately.
                        connections[-1]=(conn,response)
                    assert len(children(proc.pid))==10,children(proc.pid)
                    req(p,"app-10.test",expected=503)
                    report["active_cap_enforced"]=True
                    latencies=[]
                    def timed(i):
                        t=time.perf_counter();req(p,f"app-{i}.test");return (time.perf_counter()-t)*1000
                    with concurrent.futures.ThreadPoolExecutor(max_workers=10) as pool:
                        for _ in range(30):latencies.extend(pool.map(timed,range(10)))
                    report["concurrent_gateway_health_ms"]={"n":300,"median":round(statistics.median(latencies),3),
                        "p95":round(sorted(latencies)[284],3)}
                finally:
                    for pair in connections:
                        if isinstance(pair,tuple):pair[1].close();pair[0].close()
                        else:pair.close()
                wait_for(lambda:not children(proc.pid))
                # Verify supervisor singleton; no two gateways can own the mount.
                duplicate=subprocess.run([BIN,str(root),PB,LAUNCHER,f"127.0.0.1:{port()}"],capture_output=True,timeout=5)
                assert duplicate.returncode!=0
                req(p,"app-0.test");pid0=worker(20000);assert pid0
                proc.kill();proc.wait(timeout=5);proc=None
                wait_for(lambda:worker(20000) is None)
                report["gateway_death_worker_terminated"]=True
                # Restart with always-on enabled, independent of HTTP requests.
                apps[0]["always_on"]=True;config(root,apps);proc=start(root,p,logs)
                wait_for(lambda:worker(20000))
                time.sleep(3);assert worker(20000)
                assert req(p,"app-0.test","/api/collections/tasks/records",token=token)["items"][0]["title"]=="updated"
                report["always_on_and_restart"]=True
                report["passed"]=True
            except BaseException:
                logs.flush();logs.seek(0);print(logs.read()[-16000:].decode(errors="replace"))
                raise
            finally:
                if proc:stop(proc)
                print(json.dumps(report,indent=2),flush=True)
                Path("/data/gateway-results.json").write_text(json.dumps(report,indent=2)+"\n")

if __name__=="__main__":main()
