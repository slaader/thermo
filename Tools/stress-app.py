#!/usr/bin/env python3
"""Bounded workload verification; never changes system power/fan settings."""
import argparse,json,subprocess,time,os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--kind',choices=['cpu','gpu','single'],required=True);p.add_argument('--gpu-executable',type=Path);p.add_argument('--seconds',type=int,default=35);p.add_argument('--output',type=Path,required=True);a=p.parse_args()
assert 5<=a.seconds<=60
r=Path(__file__).resolve().parents[1];state=Path.home()/'Library/Application Support/Thermo/Diagnostics/state.json';before=json.loads(state.read_text())
loads=[];start=time.monotonic();observed=[]
try:
 if a.kind=='gpu':loads=[subprocess.Popen([str(a.gpu_executable.resolve()),str(a.seconds)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)]
 else:
  for i in range(os.cpu_count() if a.kind=='cpu' else 1):loads.append(subprocess.Popen([str(r/'.build/release/thermo-load'),str(a.seconds),'1'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True))
 while any(p.poll() is None for p in loads):
  current=json.loads(state.read_text())
  if current.get('timestamp',0)>before.get('timestamp',0) and (not observed or current['timestamp']!=observed[-1]['timestamp']):observed.append(current)
  time.sleep(.5)
 results=[]
 for p in loads:
  out,err=p.communicate();assert p.returncode==0,(p.returncode,err);results.append(json.loads(out))
finally:
 for p in loads:
  if p.poll() is None:p.terminate()
last=json.loads(state.read_text());observed.append(last)
summary={'kind':a.kind,'wall_seconds':time.monotonic()-start,'worker_count':len(loads),'workers':results,'observations':observed,'maximum_cpu_percent':max(x['cpu_percent'] for x in observed),'maximum_gpu_percent':max((x.get('gpu_percent') or 0) for x in observed),'maximum_single_core_percent':max(x.get('hottest_core_percent',0) for x in observed),'trace_errors_added':last['trace_errors']-before['trace_errors'],'missed_added':last['missed']-before['missed']}
if a.kind=='single':summary['found_single_core_process']=any(p['name']=='thermo-load' and .7<p['core_equivalents']<1.15 for x in observed for p in x.get('processes',[]))
a.output.write_text(json.dumps(summary,indent=2));print(json.dumps({k:v for k,v in summary.items() if k not in ['observations','workers']},indent=2))
assert summary['trace_errors_added']==0
assert summary['maximum_cpu_percent']>70 if a.kind=='cpu' else summary['maximum_gpu_percent']>30 if a.kind=='gpu' else summary['found_single_core_process']
