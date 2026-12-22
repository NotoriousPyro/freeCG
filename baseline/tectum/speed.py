# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Time Tectum on a prepared repository.

python baseline/tectum/speed.py NODE TECTUM_PACKAGE_DIR REPO FILE_TO_EDIT SYMBOL ROUNDS

Prints the first map, a repeated question, the first answer after an edit, the
peak memory and the size of the cache. Every command starts a new process, as an
agent does. Needs psutil. The file is restored after each round.
"""
import os,shutil,statistics as st,subprocess,sys,threading,time,psutil
N,C=sys.argv[1],os.path.join(sys.argv[2],"dist/src/cli.js")
repo,edit,symbol,rounds=*sys.argv[3:6],int(sys.argv[6])
def run(*a):
    s=time.perf_counter(); p=psutil.Popen([N,C,*a,"--root",repo],stdout=subprocess.PIPE,stderr=subprocess.STDOUT); peak=0
    out=[]; t=threading.Thread(target=lambda:out.append(p.stdout.read())); t.start()
    while p.poll() is None:
        try: peak=max(peak,sum(x.memory_info().rss for x in [p,*p.children(recursive=True)]))
        except psutil.Error: pass
        time.sleep(0.02)
    t.join(); return time.perf_counter()-s,peak/1e6,p.returncode,out[0].decode("utf8","replace")
rows=[]; path=os.path.join(repo,edit); text=open(path,encoding="utf8",newline="").read()
for n in range(rounds):
    shutil.rmtree(os.path.join(repo,".tectum/.cache"),ignore_errors=True)
    a=run("compact"); b=run("flow",symbol); name="tectumProbe%d"%n
    open(path,"w",encoding="utf8",newline="").write(text+"\nexport function %s() { return 1 }\nexport function use%s() { return %s() }\n"%(name,name,name))
    c=run("flow",name); open(path,"w",encoding="utf8",newline="").write(text)
    size=sum(os.path.getsize(os.path.join(d,f)) for d,_,fs in os.walk(os.path.join(repo,".tectum/.cache")) for f in fs)/1e6
    rows.append(dict(first=a[0],peak=a[1],query=b[0],edit=c[0],found="use"+name in c[3],mb=size,exits=[a[2],b[2],c[2]])); print(rows[-1],flush=True)
print("median",{k:round(st.median(r[k] for r in rows),2) for k in("first","peak","query","edit","mb")})
