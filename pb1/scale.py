#!/usr/bin/env python3
"""PB1 extended synthetic tests; external test supervisor, not gateway."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import contextlib
import http.client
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
from probe import FIXTURE, EMAIL, PASSWORD, HTTP, request, ports, rss, p95, start, stop

def app_dir(root):
    shutil.copytree(FIXTURE,root)
    (root/"pb_data").mkdir()
    (root/"tmp").mkdir()
    (root/"pb_data"/"marker").write_text("synthetic fixture")

def setup(port,name):
    request(port,"/api/collections/members/records","POST",
            {"email":EMAIL,"password":PASSWORD,"passwordConfirm":PASSWORD})
    token=request(port,"/api/collections/members/auth-with-password","POST",
                  {"identity":EMAIL,"password":PASSWORD})["token"]
    item=request(port,"/api/collections/tasks/records","POST",{"title":name},token)
    return token,item["id"]

def sse_event(response):
    event,data=None,[]
    while True:
        line=response.readline(65536)
        if not line: raise RuntimeError("SSE disconnected")
        if line in (b"\r\n",b"\n"):
            if data: return event,json.loads(b"\n".join(data))
            continue
        if line.startswith(b"event:"): event=line[6:].strip().decode()
        if line.startswith(b"data:"): data.append(line[5:].strip())

def realtime_and_file(port, token):
    conn=http.client.HTTPConnection("127.0.0.1",port,timeout=8)
    try:
        conn.request("GET","/api/realtime",headers={"Accept":"text/event-stream"})
        response=conn.getresponse()
        assert response.status==200,response.status
        event,data=sse_event(response)
        assert event=="PB_CONNECT",(event,data)
        request(port,"/api/realtime","POST",{"clientId":data["clientId"],"subscriptions":["tasks/*"]},token,expected=204)
        boundary="pb1_fixture_boundary"
        content=b"synthetic attachment content\n"
        body=(f"--{boundary}\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nattachment test\r\n"
              f"--{boundary}\r\nContent-Disposition: form-data; name=\"attachment\"; filename=\"fixture.txt\"\r\n"
              f"Content-Type: text/plain\r\n\r\n").encode()+content+f"\r\n--{boundary}--\r\n".encode()
        req=urllib.request.Request(f"http://127.0.0.1:{port}/api/collections/tasks/records",body,
                {"Authorization":token,"Content-Type":f"multipart/form-data; boundary={boundary}"},method="POST")
        with HTTP.open(req,timeout=8) as r: record=json.load(r)
        event,data=sse_event(response)
        assert data["action"]=="create" and data["record"]["id"]==record["id"],(event,data)
        url=f"http://127.0.0.1:{port}/api/files/{record['collectionId']}/{record['id']}/{record['attachment']}"
        with HTTP.open(url,timeout=8) as r: assert r.read()==content
        return record
    finally: conn.close()

def memory(pid):
    pss=int(next(l.split()[1] for l in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines() if l.startswith("Pss:")))
    return rss(pid),pss

def native(root, launcher, helper):
    app=root/"native"; victim=root/"victim"
    app_dir(app); app_dir(victim)
    (root/"host.db").write_text("synthetic control plane")
    with socket.socket() as listener:
        listener.bind(("127.0.0.1",0)); listener.listen()
        port=listener.getsockname()[1]
        # Test against this real supervisor PID; SIGCONT is harmless here.
        (app/"pb_data"/"native-config").write_text(f"{os.getpid()} {port}")
        assigned=ports(1)[0]
        result=subprocess.run([str(launcher),str(helper),str(app),str(app/"pb_data"),str(app/"tmp"),str(assigned),
               str(app/"pb_hooks"),str(app/"pb_migrations")],capture_output=True,text=True,timeout=10)
        print(result.stdout,result.stderr,flush=True)
        assert result.returncode==0,result
        return dict(line.split("=",1) for line in result.stdout.splitlines() if "=" in line)

def main():
    p=argparse.ArgumentParser()
    p.add_argument("binary",type=Path)
    p.add_argument("--launcher",type=Path,required=True)
    p.add_argument("--native-helper",type=Path,required=True)
    p.add_argument("--root",type=Path,default=Path("/data"))
    p.add_argument("--output",type=Path,required=True)
    args=p.parse_args()
    binary,launcher,helper=(x.resolve() for x in (args.binary,args.launcher,args.native_helper))
    report={"architecture":platform.machine(),"kernel":platform.release(),"workers":10,
            "landlock_abi":int(subprocess.check_output([str(launcher),"--abi"],text=True))}
    workers=[]
    with tempfile.TemporaryDirectory(prefix="pb1-scale-",dir=args.root) as d, contextlib.ExitStack() as stack:
        root=Path(d)
        report["native_policy"]=native(root,launcher,helper)
        apps=[root/f"app-{i}" for i in range(10)]; pp=ports(10)
        for app in apps: app_dir(app)
        # This fixed synthetic route exists only in app zero, never in a product bundle.
        (apps[0]/"pb_hooks"/"stall.pb.js").write_text('routerAdd("GET","/api/pb1/stall", (e) => { while(true) {} });')
        logs=[stack.enter_context((root/f"{i}.log").open("w+b")) for i in range(10)]
        try:
            with ThreadPoolExecutor(max_workers=10) as pool:
                futures=[pool.submit(start,binary,launcher,apps[i],pp[i],logs[i]) for i in range(10)]
                results=[None]*10; errors=[]
                for i,f in enumerate(futures):
                    try:
                        results[i]=f.result()
                        workers.append(results[i][0])
                    except Exception as e: errors.append(str(e))
                if errors: raise RuntimeError(errors)
                report["cold_health_ms"]=[round(r[1],3) for r in results]
                tokens=list(pool.map(lambda i: setup(pp[i],apps[i].name),range(10)))
                def check(i):
                    t=time.perf_counter()
                    response=request(pp[i],"/api/collections/tasks/records",token=tokens[i][0])
                    assert [x["title"] for x in response["items"]]==[apps[i].name]
                    return (time.perf_counter()-t)*1000
                times=[]
                for _ in range(30): times.extend(pool.map(check,range(10)))
                report["concurrent_http_ms"]={"n":len(times),"p95":p95(times),"median":round(statistics.median(times),3)}
                readings=[memory(w.pid) for w in workers]
                report["rss_sum_kib"]=sum(x[0] for x in readings)
                report["pss_sum_kib"]=sum(x[1] for x in readings)
                report["worker_rss_kib"]=[x[0] for x in readings]
                # Subscribe using the native SSE API; verify multipart upload, event, download.
                record=realtime_and_file(pp[1],tokens[1][0])
                report["realtime_file_roundtrip"]=True
                # Bound the runaway test externally. A stalled HTTP request alone does not prove interruption.
                stalled=pool.submit(request,pp[0],"/api/pb1/stall")
                time.sleep(.25)
                assert not stalled.done(),"stall did not stay in flight"
                healthy=list(pool.map(lambda i: request(pp[i],"/api/health"),range(1,10)))
                assert len(healthy)==9 and not stalled.done()
                workers[0].kill(); workers[0].wait(timeout=5)
                try: stalled.result(timeout=6)
                except (OSError,RuntimeError,http.client.HTTPException): pass
                else: raise AssertionError("runaway returned successfully")
                workers[0],restart_ms=start(binary,launcher,apps[0],pp[0],logs[0])
                check(0)
                report["runaway_killed_and_restarted"]=True
                report["other_nine_survived"]=True
                report["restart_health_ms"]=round(restart_ms,3)
                # Consistent offline copy into an independent stock PB directory.
                stop(workers[1])
                portable=root/"portable"
                shutil.copytree(apps[1],portable)
                portable_port=ports(1)[0]
                copylog=stack.enter_context((root/"portable.log").open("w+b"))
                copied,_=start(binary,None,portable,portable_port,copylog)
                workers.append(copied)
                restored=request(portable_port,f"/api/collections/tasks/records/{record['id']}",token=tokens[1][0])
                assert restored["attachment"]==record["attachment"]
                with HTTP.open(f"http://127.0.0.1:{portable_port}/api/files/{record['collectionId']}/{record['id']}/{record['attachment']}",timeout=8) as r:
                    assert r.read()==b"synthetic attachment content\n"
                report["offline_copy_runs_on_stock_pb"]=True
            # Aggregate limits apply to the full container, not individual workers.
            for name in ("memory.max","cpu.max","pids.max"):
                path=Path("/sys/fs/cgroup")/name
                if path.exists(): report[name]=path.read_text().strip()
            report["hard_per_app_rss_limit"]=False
            report["passed"]=True
        except BaseException:
            for log in logs:
                log.flush();log.seek(0)
                print(log.read()[-8000:].decode(errors="replace"))
            raise
        finally:
            for worker in workers: stop(worker)
            print(json.dumps(report,indent=2),flush=True)
            args.output.write_text(json.dumps(report,indent=2)+"\n")

if __name__=="__main__": main()
