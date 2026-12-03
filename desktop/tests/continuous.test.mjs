import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

const code=transformSync(fs.readFileSync(new URL('../../vendor/yuyue/reader/src/continuous.ts',import.meta.url),'utf8'),{loader:'ts',format:'cjs'}).code;

function mount(){
 const messages=[],frames=[],settings=[],previewMessages=[];let y=250;
 class Node {
  constructor(tag){this.tagName=tag;this.children=[];this.parent=null;this.style={};this.listeners=new Map();this.classList={toggle(){}};this.attributes=new Map();}
  remove(){if(this.parent){const siblings=this.parent.children;siblings.splice(siblings.indexOf(this),1);this.parent=null;}}
  append(node){node.remove();node.parent=this;this.children.push(node);}
  before(node){const parent=this.parent;node.remove();node.parent=parent;parent.children.splice(parent.children.indexOf(this),0,node);}
  after(node){const parent=this.parent;node.remove();node.parent=parent;parent.children.splice(parent.children.indexOf(this)+1,0,node);}
  setAttribute(name,value){this.attributes.set(name,value);}
  removeAttribute(name){this.attributes.delete(name);}
  addEventListener(name,fn){this.listeners.set(name,fn);}
  get isConnected(){return !!this.parent;}
  get offsetHeight(){return this.className==='yy-continuous-preview'?800:this.tagName==='main'?1600:this.children.reduce((sum,node)=>sum+node.offsetHeight,0);}
  get offsetTop(){return this.parent?this.parent.children.slice(0,this.parent.children.indexOf(this)).reduce((sum,node)=>sum+node.offsetHeight,0):0;}
 }
 const root=new Node('html'),body=new Node('body'),content=new Node('main');body.append(content);
 const win={innerHeight:800,parent:{},get scrollY(){return y;},scrollTo:(_,next)=>{y=next;}};
 const document={documentElement:root,scrollingElement:{scrollHeight:1600},createElement:tag=>{
  const node=new Node(tag);
  if(tag==='iframe'){
   node.contentDocument={body:{getBoundingClientRect:()=>({height:1600})}};
   node.contentWindow={yy:{applySettings:value=>settings.push(value)},postMessage:(message,origin)=>previewMessages.push({message,origin}),document:node.contentDocument,scrollTo(){}};
   frames.push(node);
  }
  return node;
 }};
 const module={exports:{}};
 vm.runInNewContext(code,{module,exports:module.exports,require:name=>({post:value=>messages.push(value)}),window:win,document,
  URLSearchParams,location:{search:'',origin:'http://local'},ResizeObserver:class{observe(){}},requestAnimationFrame:fn=>fn(),Math});
 return {api:module.exports,messages,frames,settings,previewMessages,body,content,root,scrollTo:value=>{y=value;},scroll:()=>y};
}

test('continuous chapters display adjacent text, carry both seam directions and restore single-chapter layout',()=>{
 const app=mount();app.api.applySettings({mode:'scrolled',fontSize:28,lineHeight:2.2,fontWeight:600,letterSpacing:1.5});
 assert.equal(app.api.configure(app.content,'/prev?yy-preview=1','/next?yy-preview=1'),true);
 assert.equal(app.frames.length,2);
 assert.equal(app.api.start(),800);assert.equal(app.scroll(),1050,'inserting a previous preview keeps the active text at its offset');
 for(const frame of app.frames)frame.listeners.get('load')();
 assert.equal(app.settings.at(-1).fontSize,28);
 assert.equal(app.previewMessages.at(-1).message.value.letterSpacing,1.5);
 assert.equal(app.previewMessages.at(-1).origin,'http://local');
 app.scrollTo(app.api.end()+37);app.api.onScroll();app.api.onScroll();
 assert.equal(app.messages.length,1);assert.equal(app.messages[0].deltaY,1);assert.equal(app.messages[0].offset,37);
 app.api.join('start',45);assert.equal(app.scroll(),app.api.start()+45);
 app.scrollTo(app.api.start()-23);app.api.onScroll();
 assert.equal(app.messages.at(-1).deltaY,-1);assert.equal(app.messages.at(-1).offset,23);
 app.api.join('start',45);app.api.configure(app.content,null,null);
 assert.equal(app.body.children.length,1);assert.equal(app.body.children[0],app.content);
 assert.equal(app.api.start(),0);assert.equal(app.scroll(),45);
 assert.equal(app.root.attributes.has('data-yy-continuous'),false);
});
