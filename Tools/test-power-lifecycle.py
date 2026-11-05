#!/usr/bin/env python3
"""Bounded recovery tests of Thermo's own power job. Restores GUI in finally."""
import json,os,signal,socket,subprocess,time
from pathlib import Path
uid=os.getuid();label=f'cz.sgdovin.Thermo.power.{uid}';path=f'/Library/PrivilegedHelperTools/cz.sgdovin.Thermo/run/{uid}-power.sock'
def pid(job):
 p=subprocess.run(['/bin/launchctl','print',job],stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,text=True)
 return next((int(x.split('=')[1]) for x in p.stdout.splitlines() if x.strip().startswith('pid = ')),None)
def children(parent):
 p=subprocess.run(['pgrep','-P',str(parent),'-x','powermetrics'],stdout=subprocess.PIPE,text=True)
 return [int(x) for x in p.stdout.split()]
def wait(check,seconds=12):
 end=time.monotonic()+seconds
 while time.monotonic()<end:
  value=check()
  if value:return value
  time.sleep(.1)
 raise AssertionError('timeout')
def exists(p):
 try:os.kill(p,0);return True
 except ProcessLookupError:return False
 except PermissionError:return True
def rootkill(p):subprocess.run(['sudo','-n','kill','-KILL',str(p)],check=True)
def connect():
 s=socket.socket(socket.AF_UNIX);s.settimeout(2);s.connect(path);return s
job='system/'+label;gui=f'gui/{uid}/cz.sgdovin.Thermo';results={}
app=pid(gui);assert app
try:
 agent=pid(job);old=wait(lambda:children(agent))[0]
 with connect() as s:assert s.recv(8)==b'THRMBUSY'
 results['second_client_busy']=True
 os.kill(app,signal.SIGSTOP);began=time.monotonic()
 try:wait(lambda:not exists(old),10);results['heartbeat_deadline_seconds']=time.monotonic()-began
 finally:os.kill(app,signal.SIGCONT)
 wait(lambda:children(pid(job)),25)
 agent=pid(job);old=children(agent)[0];rootkill(agent)
 wait(lambda:not exists(old),6);wait(lambda:pid(job) and pid(job)!=agent,12)
 results['agent_sigkill_reaped_child']=True
 wait(lambda:children(pid(job)),25)
 subprocess.run(['/bin/launchctl','kill','SIGTERM',gui],check=True)
 wait(lambda:not exists(app),8);wait(lambda:not children(pid(job)),6);time.sleep(1.1)
 with connect() as s:
  assert s.recv(8)==b'THRMP001';s.sendall(b'!')
 wait(lambda:not children(pid(job)),6);results['unknown_control_rejected']=True
 time.sleep(1.1)
 with connect() as s:assert s.recv(8)==b'THRMP001'
 wait(lambda:not children(pid(job)),6);results['disconnect_reaped_child']=True
finally:
 if app and exists(app):
  try:os.kill(app,signal.SIGCONT)
  except ProcessLookupError:pass
 subprocess.run(['/bin/launchctl','kickstart',gui],check=True)
wait(lambda:children(pid(job)),25)
results['gui_and_power_restored']=True
print(json.dumps(results,indent=2))
