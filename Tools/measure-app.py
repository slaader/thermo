#!/usr/bin/env python3
"""Read-only per-PID CPU/RSS sampling; percentages use one CPU core as 100%."""
import argparse,json,subprocess,time,statistics
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--seconds',type=int,default=60);p.add_argument('--output',type=Path,required=True);args=p.parse_args()
state=Path.home()/'Library/Application Support/Thermo/Diagnostics/state.json'
def sample():
 main_pid=json.loads(state.read_text()).get('pid') if state.exists() else -1
 lines=subprocess.check_output(['ps','-ww','-axo','pid=,time=,rss=,comm='],text=True).splitlines();out={}
 for line in lines:
  parts=line.split(maxsplit=3)
  if len(parts)<4:continue
  if (parts[3].endswith('/Thermo') and int(parts[0])==main_pid) or parts[3].endswith(('/thermo-trace','/thermo-agent','/powermetrics')):
   stamp=parts[1]; bits=stamp.split(':');seconds=sum(float(x)*60**i for i,x in enumerate(reversed(bits)))
   out[int(parts[0])]={'name':parts[3].rsplit('/',1)[-1],'cpu_seconds':seconds,'rss_bytes':int(parts[2])*1024}
 return {'time':time.monotonic(),'processes':out}
first=last=sample();samples=[];intervals={}
for i in range(args.seconds):
 time.sleep(max(0,first['time']+i+1-time.monotonic()));now=sample();dt=now['time']-last['time']
 for pid,v in now['processes'].items():
  if pid in last['processes']:intervals.setdefault(pid,[]).append((v['cpu_seconds']-last['processes'][pid]['cpu_seconds'])/dt*100)
 samples.append(now);last=now
summary={}
for pid,v in last['processes'].items():
 origin=first if pid in first['processes'] else next((x for x in samples if pid in x['processes']),None)
 if origin and last['time']>origin['time']:
  a=sorted(intervals.get(pid,[]));summary[v['name']+'-'+str(pid)]={'pid':pid,'observed_seconds':last['time']-origin['time'],'average_cpu_percent_one_core':(v['cpu_seconds']-origin['processes'][pid]['cpu_seconds'])/(last['time']-origin['time'])*100,'p50_cpu_percent_one_core':statistics.median(a) if a else None,'p95_cpu_percent_one_core':a[int((len(a)-1)*.95)] if a else None,'rss_start_bytes':origin['processes'][pid]['rss_bytes'],'rss_end_bytes':v['rss_bytes'],'rss_max_bytes':max(s['processes'].get(pid,{}).get('rss_bytes',0) for s in samples)}

state=Path.home()/'Library/Application Support/Thermo/Diagnostics/state.json'
result={'wall_seconds':last['time']-first['time'],'processes':summary,'app_diagnostics':json.loads(state.read_text()) if state.exists() else None}
args.output.parent.mkdir(parents=True,exist_ok=True);args.output.write_text(json.dumps(result,indent=2));print(json.dumps(result,indent=2))
