"""Bounded end-to-end checks using the actual single-file Windows executable."""
import argparse
import json
import os
import subprocess
import time
import urllib.request
from pathlib import Path

parser=argparse.ArgumentParser()
parser.add_argument('--exe',required=True);parser.add_argument('--root',required=True)
parser.add_argument('--cache',required=True);parser.add_argument('--report',required=True)
parser.add_argument('--hold',action='store_true')
args=parser.parse_args();root=Path(args.root).resolve();cache=Path(args.cache).resolve()
report={};process=None;session=None

def call(route,data=None,timeout=8):
    request=urllib.request.Request(f'http://127.0.0.1:{session["port"]}'+route,data=json.dumps(data).encode() if data is not None else None,headers={'Content-Type':'application/json','X-Session':session['token']})
    with urllib.request.urlopen(request,timeout=timeout) as response:return json.load(response)

def launch():
    global process,session
    session_path=root/'青简数据/session.json';before=session_path.read_text() if session_path.exists() else None
    env=dict(os.environ,LOCALAPPDATA=str(cache),APPDATA=str(cache/'roaming'),TSF_LIBRARY_ROOT=str(root),TSF_WINDOW_TITLE='青简独立版检查')
    start=time.perf_counter();process=subprocess.Popen([args.exe],env=env,creationflags=0x08000000)
    while time.perf_counter()-start<40:
        if session_path.exists() and session_path.read_text()!=before:
            session=json.loads(session_path.read_text())
            try:
                health=call('/api/health',timeout=1)
                if health.get('ok'):return round(time.perf_counter()-start,3)
            except (OSError,ValueError):pass
        if process.poll() is not None:raise RuntimeError(f'应用退出：{process.returncode}')
        time.sleep(.05)
    raise TimeoutError('独立版未能在 40 秒内启动')

def stop():
    if process is not None and process.poll() is None:
        subprocess.run(['taskkill','/PID',str(process.pid),'/T','/F'],capture_output=True)
        process.wait(timeout=8)

def wait_search(query,scope='body',expected=None):
    begin=time.perf_counter();request={'q':query,'scope':scope,'size':40}
    first=call('/api/find',request);first_seconds=time.perf_counter()-begin;value=first
    while value.get('search_pending') or value.get('semantic_pending'):
        if time.perf_counter()-begin>20:raise TimeoutError('搜索未完成：'+query)
        time.sleep(.08);value=call('/api/find',request)
    if value.get('search_error'):raise AssertionError(value['search_error'])
    if expected is not None:assert value['total']==expected,(query,value['total'],expected)
    return {'first_seconds':round(first_seconds,4),'complete_seconds':round(time.perf_counter()-begin,4),'total':value['total']}

try:
    report['cold_start_seconds']=launch()
    begin=time.perf_counter()
    while True:
        state=call('/api/library')
        if not state['scanning'] and state['files']>=88:break
        if time.perf_counter()-begin>15:raise TimeoutError('书库扫描没有结束')
        time.sleep(.05)
    report['scan']={k:state.get(k) for k in ('files','scan_seconds','scan_total','scan_processed')}
    stats=call('/api/stat')
    filters={'q':'','scope':'all','cls':list(stats['cls_counts']),'methods':['男→女','女→女','女→男','扶她双性','人→物','人→雌兽','人→非人雌性','男→男','不确定']}
    result=call('/api/find',filters);assert result['total']>=87,result['total']
    report['default_library_total']=result['total']
    main=next(c for c in stats['cls_counts'].values() if c['name']=='1修仙');assert main['total']>=82
    assert main['youh']>0 and main['wuh']>0
    report['categories']=stats['cls_counts']
    for name,needle in [('旧编码','江南春雨'),('宽字符','宽字符编码'),('双卷故事','下册的城市')]:
        result=call('/api/find',{'q':name,'scope':'title'});assert result['results'],name
        book=call('/api/book?bid='+result['results'][0]['book']['bid'])['book'];files=[f for f in book['desktop_files'] if f['present']]
        file=next(f for f in files if '下册' in f['rel']) if name=='双卷故事' else files[0]
        reader=call('/api/reader?fid='+str(file['id']));assert reader['sections'],name
        page=urllib.request.Request(f'http://127.0.0.1:{session["port"]}/reader/{file["id"]}/0?token={session["token"]}')
        with urllib.request.urlopen(page,timeout=10) as response:markup=response.read().decode()
        assert needle in markup,(name,'正文编码或章节不正确')
        if name=='双卷故事':
            assert len(files)==2
            saved={'fid':file['id'],'section':0,'page':1,'settings':{'fontSize':23}}
            call('/api/progress',{'bid':book['bid'],'progress':saved});report['saved_file']={'bid':book['bid'],'fid':file['id']}
    report['decoding_and_multiple_files']='passed'
    call('/api/settings',{'reader':{'fontSize':23,'mode':'scroll'}})
    begin=time.perf_counter()
    while True:
        state=call('/api/library')
        if not state.get('indexing_files') and not state['scanning'] and state['indexed']+len(state['failures'])>=state['files']:break
        if time.perf_counter()-begin>90:raise TimeoutError('正文索引没有结束')
        time.sleep(.2)
    report['indexing']={k:state.get(k) for k in ('indexed','errors','failures')}
    assert not state['failures'],state['failures']
    report['search']={q:wait_search(q) for q in ('龙','龙门','星河','静谧的山谷')}
    assert report['search']['龙门']['total']>=81
    assert report['search']['静谧的山谷']['total']==80
    start=time.perf_counter();call('/api/library/progress');report['progress_api_seconds']=round(time.perf_counter()-start,4)
    stop();report['warm_start_seconds']=launch()
    saved=report['saved_file'];progress=call('/api/progress?bid='+saved['bid'])
    assert progress['fid']==saved['fid'] and progress['page']==1
    assert call('/api/settings')['reader']['fontSize']==23
    report['saved_progress_and_settings']='passed'
    report['status']='passed'
except Exception as error:
    report['status']='failed';report['error']=repr(error)
    raise
finally:
    Path(args.report).write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
    print(json.dumps(report,ensure_ascii=False,indent=2),flush=True)
    if not args.hold:stop()
