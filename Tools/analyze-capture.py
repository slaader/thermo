#!/usr/bin/env python3
"""Validate capture accounting and produce ten-second history plus evidence."""
import argparse
from collections import defaultdict
import json
from pathlib import Path

def records(path):
    return [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]

def percentile(values, fraction):
    values=sorted(values)
    return values[int((len(values)-1)*fraction)] if values else None

def analyze(probe_path, trace_path):
    probe=records(probe_path); trace=records(trace_path)
    samples=[r for r in probe if r['type']=='sample']
    frames=[r for r in trace if r['type']=='attribution']
    assert samples and frames
    psummary=next(r for r in probe if r['type']=='summary')
    tsummary=next(r for r in trace if r['type']=='summary')
    bins={}; totals=defaultdict(int);steady_totals=defaultdict(int)
    origin=frames[0]['start_ns']
    invalid_sums=[]
    for frame in frames:
        duration=frame['end_ns']-frame['start_ns']
        assert duration==250_000_000
        index=(frame['start_ns']-origin)//10_000_000_000
        # Source frames and 10-second buckets share the same origin.
        assert (frame['end_ns']-origin-1)//10_000_000_000==index
        bucket=bins.setdefault(index,{'start_ns':origin+index*10_000_000_000,'duration_ns':0,'cores':defaultdict(lambda:defaultdict(int))})
        bucket['duration_ns']+=duration
        for core in frame['cores']:
            if sum(s['time_ns'] for s in core['shares'])!=duration:
                invalid_sums.append((frame['sequence'],core['core_id']))
            for share in core['shares']:
                key=(share['kind'],share['pid'],share['task_id'],share['name'])
                bucket['cores'][core['core_id']][key]+=share['time_ns']
                totals[share['kind']]+=share['time_ns']
                if frame['sequence']>=4:steady_totals[share['kind']]+=share['time_ns']
    history=[]
    for index,b in sorted(bins.items()):
        result={'index':index,'start_ns':b['start_ns'],'duration_ns':b['duration_ns'],'complete':b['duration_ns']==10_000_000_000,'cores':[]}
        for core,shares in sorted(b['cores'].items()):
            values=[{'kind':k[0],'pid':k[1],'trace_task_id':k[2],'name':k[3],'time_ns':v,'percent':v/b['duration_ns']*100} for k,v in shares.items()]
            assert sum(s['time_ns'] for s in values)==b['duration_ns']
            result['cores'].append({'core_id':core,'shares':sorted(values,key=lambda r:r['time_ns'],reverse=True)})
        history.append(result)
    control=None
    selected=frames[4:]
    if len(selected)>1 and selected[0]['watched_pid']>0 and selected[0]['watched_cpu_ns'] is not None and selected[-1]['watched_cpu_ns'] is not None:
        pid=selected[0]['watched_pid']
        attributed=sum(s['time_ns'] for f in selected[1:] for c in f['cores'] for s in c['shares'] if s['kind']=='application' and s['pid']==pid)
        counter=selected[-1]['watched_cpu_ns']-selected[0]['watched_cpu_ns']
        span=selected[-1]['end_ns']-selected[0]['end_ns']
        control={'pid':pid,'window_seconds':span/1e9,'attributed_seconds':attributed/1e9,'counter_seconds':counter/1e9,'error_percentage_points':(attributed-counter)/span*100,'reference':'independent libproc process CPU counter; not an independent per-core profiler'}
    intervals=[(b['published_ns']-a['published_ns'])/1e6 for a,b in zip(frames,frames[1:])]
    denominator=sum(steady_totals.values())
    evidence={'probe':psummary,'trace':tsummary,'frame_count':len(frames),'core_count':len(frames[0]['cores']),'invalid_core_frame_sums':invalid_sums,'ten_second_complete_buckets':sum(b['complete'] for b in history),'publication_intervals_in_200_350_ms_percent':sum(200<=v<=350 for v in intervals)/len(intervals)*100,'publication_max_ms':max(intervals),'steady_state_percent_by_kind':{k:v/denominator*100 for k,v in steady_totals.items()},'control_validation':control}
    assert not invalid_sums
    assert not tsummary['abi_errors'] and not tsummary['dropped_notifications'] and not tsummary['table_overflows']
    return evidence,history

if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('--probe',required=True);parser.add_argument('--trace',required=True);parser.add_argument('--output',required=True)
    parser.add_argument('--core-only')
    args=parser.parse_args();out=Path(args.output);out.mkdir(parents=True,exist_ok=True)
    evidence,history=analyze(args.probe,args.trace)
    if args.core_only:
        evidence['core_only_probe']=next(r for r in records(args.core_only) if r['type']=='summary')
    (out/'verification.json').write_text(json.dumps(evidence,indent=2,ensure_ascii=False)+'\n')
    (out/'per-core-history-10s.json').write_text(json.dumps(history,indent=2,ensure_ascii=False)+'\n')
    print(json.dumps(evidence,indent=2,ensure_ascii=False))
