import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

const code=transformSync(fs.readFileSync(new URL('../src/Startup.tsx',import.meta.url),'utf8'),{loader:'tsx',format:'cjs',jsx:'automatic'}).code;
function startup({mode='choose',files=[],failOpen='',format='txt'}={}){
 const slots=[],effects=[],listeners=new Map(),calls=[];let index=0,dirty=true,tree,pending=files,connected=false;
 const book={bid:'reader-1',name:'拖入的小说',desktop_files:[{id:1000000000,bid:'reader-1',format,rel:'测试书.'+format}]};
 const invoke=async(command,args)=>{
  calls.push({command,args});
  if(command==='take_reader_files'){const result=pending;pending=[];return result;}
  if(command==='start_reader_mode')return 'http://127.0.0.1:1234?token=session';
  if(command==='open_reader_file'){assert.ok(connected);if(failOpen)throw failOpen;return {book};}
 };
 const hooks={
  useRef:value=>{const i=index++;return slots[i]??={current:value};},
  useState:value=>{const i=index++;if(!(i in slots))slots[i]=typeof value==='function'?value():value;return [slots[i],next=>{slots[i]=typeof next==='function'?next(slots[i]):next;dirty=true;}];},
  useCallback:(fn,deps)=>{const i=index++;return (slots[i]??={fn,deps}).fn;},
  useEffect:(fn,deps)=>{const i=index++,old=slots[i];if(!old||deps.some((v,n)=>!Object.is(v,old.deps[n])))effects.push(()=>{old?.cleanup?.();slots[i]={deps,cleanup:fn()};});},
 };
 const jsx=(type,props)=>({type,props:props||{}}),module={exports:{}};
 const imports={react:hooks,'react/jsx-runtime':{jsx,jsxs:jsx},'lucide-react':new Proxy({},{get:(_,name)=>String(name)}),'./Reader':{Reader:'Reader'},
  './api':{connectReader:()=>{connected=true;},cleanTitle:s=>s,api:async route=>route==='/api/archive'?{members:[{name:'甲.txt'},{name:'乙.txt'}]}:{}}};
 const window={__QINGJIAN__:{mode},__TAURI_INTERNALS__:{invoke},addEventListener:(name,fn)=>{if(!listeners.has(name))listeners.set(name,new Set());listeners.get(name).add(fn);},removeEventListener:(name,fn)=>listeners.get(name)?.delete(fn)};
 vm.runInNewContext(code,{module,exports:module.exports,require:name=>imports[name],window,Promise,Error,String,setInterval:()=>1,clearInterval(){}});
 function visit(node,fn){if(!node||typeof node!=='object')return;if(Array.isArray(node)){node.forEach(v=>visit(v,fn));return;}fn(node);visit(node.props?.children,fn);}
 function render(){index=0;dirty=false;tree=module.exports.Startup();while(effects.length)effects.shift()();}
 async function settle(){for(let i=0;i<8;i++){await new Promise(setImmediate);while(dirty)render();}}
 function find(predicate){let result;visit(tree,node=>{if(predicate(node))result=node;});return result;}
 function emit(name,event){for(const fn of listeners.get(name)||[])fn(event);}
 render();return {calls,settle,find,emit,drop:paths=>{pending=paths;emit('qingjian-file-drag',{detail:'drop'});},unmount:()=>{for(const slot of slots)slot?.cleanup?.();}};
}

test('ordinary launch waits for a mode and reader mode waits for a dropped file',async()=>{
 const app=startup();await app.settle();
 assert.ok(app.find(n=>n.props['aria-label']==='选择启动模式'));
 assert.equal(app.calls.filter(c=>c.command==='start_reader_mode'||c.command==='start_library_mode').length,0);
 app.find(n=>n.type==='button'&&n.props.children?.some?.(c=>c?.type==='h2'&&c.props.children==='阅读模式')).props.onClick();await app.settle();
 assert.ok(app.find(n=>n.props['aria-label']==='拖入书籍'));
 assert.equal(app.calls.filter(c=>c.command==='start_reader_mode').length,0);
 app.drop(['D:\\书\\小说.txt']);await app.settle();
 assert.equal(app.find(n=>n.type==='Reader').props.file.id,1000000000);
 assert.equal(app.calls.filter(c=>c.command==='start_library_mode').length,0);
 app.find(n=>n.type==='Reader').props.onClose();await app.settle();
 assert.ok(app.find(n=>n.props['aria-label']==='拖入书籍'));app.unmount();
});

test('a file supplied at launch opens directly in reader mode without library startup',async()=>{
 const app=startup({mode:'reader',files:['D:\\中文 空格 & 文件.txt']});await app.settle();
 assert.ok(app.find(n=>n.type==='Reader'));
 assert.equal(app.calls.find(c=>c.command==='open_reader_file').args.path,'D:\\中文 空格 & 文件.txt');
 assert.equal(app.calls.filter(c=>c.command==='start_library_mode').length,0);
 app.emit('qingjian-close-request');await app.settle();
 assert.equal(app.calls.at(-1).command,'finish_close');app.unmount();
});

test('invalid drops leave a usable drop screen and do not enter the library',async()=>{
 const app=startup({mode:'reader',failOpen:'请拖入书籍文件'});await app.settle();
 app.drop(['a.txt','b.txt']);await app.settle();
 assert.ok(app.find(n=>n.props.role==='alert'));assert.equal(app.calls.filter(c=>c.command==='open_reader_file').length,0);
 app.drop(['D:\\文件夹']);await app.settle();
 assert.equal(app.find(n=>n.props.role==='alert').props.children[0].props.children,'请拖入书籍文件');
 assert.ok(app.find(n=>n.props['aria-label']==='拖入书籍'));app.unmount();
});

test('a dropped ZIP shows its member choices before reading',async()=>{
 const app=startup({mode:'reader',files:['D:\\合集.zip'],format:'zip'});await app.settle();
 assert.ok(app.find(n=>n.props['aria-label']==='选择压缩包内的书籍'));
 assert.equal(app.find(n=>n.type==='Reader'),undefined);app.unmount();
});
