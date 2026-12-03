"""Index a real book directory with an empty, isolated profile."""
import argparse
import json
import os
import subprocess
import time
import urllib.request
from pathlib import Path

p=argparse.ArgumentParser();p.add_argument('--exe',required=True);p.add_argument('--runtime');p.add_argument('--cache');p.add_argument('--root',required=True);p.add_argument('--profile',required=True);p.add_argument('--report',required=True);p.add_argument('--seconds',type=int,default=300);p.add_argument('--resume',action='store_true')
args=p.parse_args();profile=Path(args.profile);profile.mkdir(parents=True,exist_ok=True)
if (profile/'library.sqlite').exists() and not args.resume:raise SystemExit('需要空白测试目录，已有索引保留')
env=dict(os.environ,TSF_PROFILE=args.profile,TSF_LIBRARY_ROOT=args.root,APPDATA=str(profile/'roaming'),TSF_WINDOW_TITLE='青简空白索引检查')
env.pop('TSF_RUNTIME',None)
if args.runtime:env['TSF_RUNTIME']=args.runtime
if args.cache:env['LOCALAPPDATA']=args.cache
before=(profile/'session.json').read_text() if (profile/'session.json').exists() else None
report={'resumed':args.resume};start=time.perf_counter();process=subprocess.Popen([args.exe],env=env,creationflags=0x08000000)

def call(route,data=None,timeout=10):
    req=urllib.request.Request(f'http://127.0.0.1:{session["port"]}'+route,data=json.dumps(data).encode() if data is not None else None,headers={'Content-Type':'application/json','X-Session':session['token']})
    with urllib.request.urlopen(req,timeout=timeout) as response:return json.load(response)

try:
    while time.perf_counter()-start<30:
        if (profile/'session.json').exists() and (profile/'session.json').read_text()!=before:
            session=json.loads((profile/'session.json').read_text())
            try:call('/api/health');break
            except OSError:pass
        time.sleep(.05)
    else:raise TimeoutError('启动失败')
    report['startup_seconds']=round(time.perf_counter()-start,3)
    samples=[];last_print=0;title_checked=False
    while time.perf_counter()-start<args.seconds:
        t=time.perf_counter();state=call('/api/library/progress');latency=time.perf_counter()-t
        if not state['scanning'] and not title_checked:
            stats=call('/api/stat');report['categories']=stats['cls_counts'];report['books']=stats['n_books'];report['files']=state['files'];report['scan_seconds']=state['scan_seconds']
            assert len(report['categories'])==4,report['categories']
            begin=time.perf_counter();value=call('/api/find',{'q':'目录','scope':'title','size':40});report['title_search_seconds']=round(time.perf_counter()-begin,4);assert value['total']>0
            title_checked=True
        done=state.get('index_processed',0)
        if time.perf_counter()-last_print>15:
            print('TEXT_INDEX',done,'/',state.get('index_total',0),'SECONDS',round(time.perf_counter()-start,1),flush=True);last_print=time.perf_counter()
        samples.append({'seconds':round(time.perf_counter()-start,2),'processed':done,'api_seconds':round(latency,4)})
        if title_checked and not state.get('indexing_files') and done>=state.get('index_total',0)>0:break
        time.sleep(.35)
    else:raise TimeoutError('正文索引未在本轮时限内完成')
    report['text_index_seconds']=round(time.perf_counter()-start-report['startup_seconds'],3)
    library=call('/api/library');report['indexed']=library['indexed'];report['failures']=library['failures'];report['progress_samples']=samples
    begin=time.perf_counter();value=call('/api/find',{'q':'修仙','scope':'body','size':40});report['body_search_first_seconds']=round(time.perf_counter()-begin,4)
    while value.get('search_pending'):
        if time.perf_counter()-begin>20:raise TimeoutError('全文查询未完成')
        time.sleep(.08);value=call('/api/find',{'q':'修仙','scope':'body','size':40})
    if value.get('search_error'):raise RuntimeError(value['search_error'])
    report['body_search_complete_seconds']=round(time.perf_counter()-begin,4);report['body_search_total']=value['total'];assert value['total']>0
    report['status']='passed'
except Exception as error:
    report['status']='failed';report['error']=repr(error);raise
finally:
    Path(args.report).write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
    print(json.dumps({k:v for k,v in report.items() if k!='progress_samples'},ensure_ascii=False,indent=2),flush=True)
    subprocess.run(['taskkill','/PID',str(process.pid),'/T','/F'],capture_output=True)
