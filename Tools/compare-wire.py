#!/usr/bin/env python3
import struct,json,argparse
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--binary',type=Path,required=True);p.add_argument('--json',type=Path,required=True);p.add_argument('--output',type=Path,required=True);a=p.parse_args()
raw=a.binary.read_bytes();offset=0;frames=[];kinds=['unattributed','application','system','idle','interrupt']
while offset<len(raw):
 magic,version,flags,length,ncores,seq,start,end,nt,ns=struct.unpack_from('<IHHIIQQQII',raw,offset)
 assert magic==0x54484d31 and version in (1,2,3,4) and not flags
 header=144 if version==4 else 128 if version==3 else 112 if version==2 else 48
 assert length==header+84*nt+16*ns
 tasks=[]
 for i in range(nt):
  idx,pid,task,kind,name=struct.unpack_from('<IiQI64s',raw,offset+header+i*84);assert idx==i
  tasks.append((pid,task,kinds[kind]))
 shares={};totals=[0]*ncores
 for i in range(ns):
  core,task,ns=struct.unpack_from('<IIQ',raw,offset+header+84*nt+i*16);key=(core,*tasks[task]);shares[key]=shares.get(key,0)+ns;totals[core]+=ns
 assert all(x==250000000 for x in totals)
 frames.append((start,end,shares));offset+=length
reference=[json.loads(x) for x in a.json.read_text().splitlines() if x.startswith('{')];reference=[x for x in reference if x.get('type')=='attribution']
assert len(frames)==len(reference)
for b,j in zip(frames,reference):
 expected={}
 for c in j['cores']:
  for row in c['shares']:
   key=(c['core_id'],row['pid'],row['task_id'],row['kind']);expected[key]=expected.get(key,0)+row['time_ns']
 assert b[0]==j['start_ns'] and b[1]==j['end_ns'] and b[2]==expected
result={'frames':len(frames),'all_core_times_exact_match':True,'binary_bytes':len(raw),'json_bytes':a.json.stat().st_size,'ratio':len(raw)/a.json.stat().st_size}
a.output.write_text(json.dumps(result,indent=2));print(json.dumps(result,indent=2))
