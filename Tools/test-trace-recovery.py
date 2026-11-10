#!/usr/bin/env python3
"""Exercise actual stale-frame and silent-source recovery without weakening validation."""
import json,os,signal,subprocess,time
from pathlib import Path
state=Path.home()/'Library/Application Support/Thermo/Diagnostics/state.json'
def read():return json.loads(state.read_text())
def wait(check,seconds=45):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  s=read()
  if check(s):return s
  time.sleep(.2)
 raise AssertionError('recovery timeout: '+str({k:read().get(k) for k in ['trace_status','trace_errors','trace_generation','last_trace_failure']}))
def child():
 lines=subprocess.check_output(['ps','-axo','pid=,comm='],text=True).splitlines()
 return next(int(l.split()[0]) for l in lines if l.split(maxsplit=1)[-1]=='/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-trace')
def root_signal(pid,name):subprocess.run(['sudo','-n','kill','-'+name,str(pid)],check=True)
def live_app(s):
 pid=s.get('pid')
 if not isinstance(pid,int) or pid<=0:return False
 result=subprocess.run(['ps','-p',str(pid),'-o','uid=,args='],capture_output=True,text=True)
 fields=result.stdout.strip().split(maxsplit=1)
 return len(fields)==2 and fields[0]==str(os.getuid()) and fields[1].startswith('/Applications/Thermo.app/Contents/MacOS/Thermo ') and '--network-test' not in fields[1]
# Since 0.13 the trace runs only on demand; keep it running for the test (the app re-reads this default
# every 8 samples) and restore the user's setting afterwards.
DOMAIN='cz.sgdovin.Thermo'
previous=subprocess.run(['defaults','read',DOMAIN,'traceAlways'],capture_output=True,text=True).stdout.strip()
subprocess.run(['defaults','write',DOMAIN,'traceAlways','-bool','true'],check=True)
import atexit
atexit.register(lambda:subprocess.run(['defaults','write',DOMAIN,'traceAlways','-bool','true' if previous=='1' else 'false']))
base=wait(lambda s:s['trace_available'] and live_app(s));results={}
app=base['pid'];before=base['trace_generation'];began=time.time()
os.kill(app,signal.SIGSTOP)
try:time.sleep(1.5)
finally:os.kill(app,signal.SIGCONT)
a=wait(lambda s:s['timestamp']>began and s['trace_available'] and s['trace_generation']>before)
results['stale_frames_recovered']={k:a.get(k) for k in ['trace_generation','trace_errors','last_trace_failure','shared_validation_errors','attribution_sum_max_error_ns']}
before=a['trace_generation'];pid=child();began=time.time();root_signal(pid,'STOP')
try:time.sleep(3)
finally:
 subprocess.run(['sudo','-n','kill','-CONT',str(pid)],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
b=wait(lambda s:s['timestamp']>began and s['trace_available'] and s['trace_generation']>before)
results['silent_source_recovered']={k:b.get(k) for k in ['trace_generation','trace_errors','last_trace_failure','shared_validation_errors','attribution_sum_max_error_ns']}
assert b['attribution_sum_max_error_ns']==0
print(json.dumps(results,indent=2))
