#!/usr/bin/env python3
"""Compare per-core/per-process time against Instruments for the SAME ktrace."""
from collections import defaultdict
from pathlib import Path
import argparse,json,xml.etree.ElementTree as ET

def compare(replay, reference, origin, start=1.0,end=9.0):
    records=[json.loads(l) for l in Path(replay).read_text().splitlines() if l.strip()]
    first=next(r for r in records if r['type']=='trace_origin')
    cli=json.loads(Path(origin).read_text())
    assert first['debugid']==cli['debugid'] and first['core_id']==cli['cpuid'] and first['thread_id']==int(cli['threadid'])
    offset=first['timestamp_ns']-int(cli['timestampns'])
    lo=int(start*1e9);hi=int(end*1e9);span=hi-lo
    native=defaultdict(int);expected=defaultdict(int);names={}
    for record in records:
        if record['type']!='attribution':continue
        a=record['start_ns']-offset;b=record['end_ns']-offset
        if b<=lo or a>=hi:continue
        # The chosen validation boundaries must coincide with replay frames.
        assert a>=lo and b<=hi
        for core in record['cores']:
            for s in core['shares']:
                if s['kind']=='application' and s['pid']>0:
                    native[(core['core_id'],s['pid'])]+=s['time_ns'];names[s['pid']]=s['name']
    root=ET.parse(reference).getroot()
    refs={e.attrib['id']:e for e in root.iter() if 'id' in e.attrib}
    def resolve(e):return refs[e.attrib['ref']] if 'ref' in e.attrib else e
    running_rows=0
    for row in root.iter('row'):
        cols=list(row)
        if resolve(cols[2]).text!='Running':continue
        core=resolve(cols[5])
        if core.tag!='core':continue
        process=resolve(cols[4]);pid=resolve(process.find('pid'))
        if int(pid.text)<=0:continue
        a=int(resolve(cols[0]).text);b=a+int(resolve(cols[3]).text)
        overlap=max(0,min(b,hi)-max(a,lo))
        if overlap:expected[(int(core.text),int(pid.text))]+=overlap;running_rows+=1
    pairs=[]
    for key in native.keys()|expected.keys():
        a=native[key]/span*100;b=expected[key]/span*100
        pairs.append({'core_id':key[0],'pid':key[1],'name':names.get(key[1],str(key[1])),'thermo_percent':a,'instruments_percent':b,'absolute_error_pp':abs(a-b)})
    significant=[p for p in pairs if max(p['thermo_percent'],p['instruments_percent'])>=1]
    assert significant
    worst=sorted(significant,key=lambda p:p['absolute_error_pp'],reverse=True)
    return {'same_capture':True,'window_start_seconds':start,'window_end_seconds':end,'core_process_pair_count':len(pairs),'significant_pair_count':len(significant),'reference_running_rows':running_rows,'maximum_error_pp':worst[0]['absolute_error_pp'],'mean_error_pp':sum(p['absolute_error_pp'] for p in significant)/len(significant),'tolerance_pp':3,'passed':worst[0]['absolute_error_pp']<=3,'worst_pairs':worst[:10]}

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--replay',required=True);p.add_argument('--reference',required=True);p.add_argument('--origin',required=True);p.add_argument('--output',required=True)
    args=p.parse_args();r=compare(args.replay,args.reference,args.origin)
    Path(args.output).write_text(json.dumps(r,indent=2,ensure_ascii=False)+'\n')
    print(json.dumps(r,indent=2,ensure_ascii=False));raise SystemExit(0 if r['passed'] else 1)
