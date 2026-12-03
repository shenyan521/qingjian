import {useState} from 'react';
import {Check,RotateCcw} from 'lucide-react';
import {READER_DEFAULTS,ReaderSettings} from './readerDefaults';

export function ReaderPreferences({value,onChange,kind='html'}:{value:ReaderSettings;onChange:(v:ReaderSettings)=>void;kind?:string}) {
  const [tab,setTab]=useState('reading');
  const set=<K extends keyof ReaderSettings>(key:K,next:ReaderSettings[K])=>onChange({...value,[key]:next});
  const select=<K extends keyof ReaderSettings>(label:string,key:K,options:[string,string][])=>
    <label className="preference-row"><span>{label}</span><select value={String(value[key])} onChange={e=>set(key,e.target.value as ReaderSettings[K])}>{options.map(([v,t])=><option value={v} key={v}>{t}</option>)}</select></label>;
  const range=(label:string,key:keyof ReaderSettings,min:number,max:number,step:number,unit='')=>
    <label className="preference-row preference-range"><span>{label}</span><input aria-label={label} type="range" min={min} max={max} step={step} value={Number(value[key])} onChange={e=>set(key,+e.target.value as never)}/><output>{Number(value[key]).toLocaleString('zh-CN',{maximumFractionDigits:2})}{unit}</output></label>;
  const toggle=(label:string,key:keyof ReaderSettings)=>
    <label className="preference-row"><span>{label}</span><input className="preference-switch" type="checkbox" checked={Boolean(value[key])} onChange={e=>set(key,e.target.checked as never)}/></label>;
  return <div className="reader-preferences">
    <div className="preferences-tabs" role="tablist" aria-label="阅读器设置分类">{[['reading','阅读'],['type','排版'],['controls','操作']].map(([key,label])=><button role="tab" aria-selected={tab===key} key={key} className={tab===key?'active':''} onClick={()=>setTab(key)}>{label}</button>)}</div>
    {tab==='reading'&&<>
      <div className="preference-section-title">阅读方式</div>
      <div className="preference-segments">{[['paginated','翻页'],['scrolled','滚动']].map(([mode,label])=><button key={mode} className={value.mode===mode?'selected':''} aria-pressed={value.mode===mode} onClick={()=>set('mode',mode as ReaderSettings['mode'])}>{label}</button>)}</div>
      {kind!=='pdf'&&value.mode==='scrolled'&&<label className="preference-row"><span>章节滚动</span><select aria-label="章节滚动方式" value={value.scrollChapters} onChange={e=>set('scrollChapters',e.target.value as ReaderSettings['scrollChapters'])}><option value="single">单章滚动</option><option value="continuous">连续章节</option></select></label>}
      {kind!=='pdf'&&<label className="preference-row"><span>分栏</span><select value={value.cols} onChange={e=>set('cols',e.target.value==='auto'?'auto':+e.target.value as 1|2)} disabled={value.mode==='scrolled'}><option value={1}>单栏</option><option value={2}>双栏</option><option value="auto">随窗口自动调整</option></select></label>}
      <div className="preference-section-title">纸张</div>
      <div className="paper-presets">{[['plain','白纸'],['kami','暖纸'],['sage','护眼'],['dark','夜间'],['kaminight','暖夜'],['eink','墨水']].map(([paper,label])=><button key={paper} className={'paper-preset '+paper+(value.paper===paper?' selected':'')} aria-pressed={value.paper===paper} onClick={()=>set('paper',paper)}><span>{value.paper===paper?<Check size={14}/>:null}</span>{label}</button>)}</div>
      {kind!=='pdf'&&select('纹理','texture',[['','无'],['grain','细纹'],['xuan','宣纸'],['linen','亚麻']])}
      {toggle('自定义纸张颜色','customColors')}
      {value.customColors&&<><label className="preference-row"><span>背景色</span><input type="color" aria-label="背景色" value={value.backgroundColor} onChange={e=>set('backgroundColor',e.target.value)}/></label><label className="preference-row"><span>文字色</span><input type="color" aria-label="文字色" value={value.textColor} onChange={e=>set('textColor',e.target.value)}/></label></>}
      {range('阅读亮度','brightness',35,100,5,'%')}
      <div className="preference-section-title">显示</div>
      {toggle('显示阅读进度','showProgress')}{toggle('显示时钟','showClock')}
    </>}
    {tab==='type'&&(kind==='pdf'?<>
      <div className="preference-section-title">PDF 页面</div>
      {select('缩放方式','pdfScale',[['width','适合宽度'],['page','适合页面'],['custom','自定义比例']])}
      {value.pdfScale==='custom'&&range('缩放比例','pdfZoom',50,200,10,'%')}
    </>:<>
      <div className="preference-section-title">字体</div>
      {select('字体','font',[['serif','宋体'],['sans','黑体'],['kai','楷体'],['mono','等宽'],['custom','自定义字体']])}
      {value.font==='custom'&&<label className="preference-row preference-font"><span>字体名称</span><input value={value.customFont} onChange={e=>set('customFont',e.target.value)} placeholder="已安装的字体名称" aria-label="自定义字体名称"/></label>}
      {range('字号','fontSize',12,42,1,' px')}{range('字重','fontWeight',300,700,100)}
      <div className="preference-section-title">间距与对齐</div>
      {range('行距','lineHeight',1.2,3,0.05)}{range('段间距','paragraphSpacing',0,2,0.1,' em')}{range('字间距','letterSpacing',-1,4,0.25,' px')}
      {select('对齐','justify',[['auto','随纸张'],['0','左对齐'],['1','两端对齐']])}{select('首行缩进','indent',[['auto','随纸张'],['1','缩进两字'],['0','不缩进']])}{toggle('中文标点压缩','compress')}
      <div className="preference-section-title">页边距</div>
      {range('左右','margin',16,160,2,' px')}{range('上边距','top',0,120,4,' px')}{range('下边距','bottom',0,120,4,' px')}
    </>)}
    {tab==='controls'&&<>
      <div className="preference-section-title">翻页</div>
      {toggle('滚轮翻页','wheelPaging')}{toggle('反转滚轮方向','wheelReverse')}{range('滚轮触发距离','wheelThreshold',10,120,5)}{range('翻页间隔','wheelInterval',120,600,20,' ms')}
      {toggle('点击书页两侧翻页','clickToTurn')}{toggle('键盘翻页','keyboardPaging')}{kind!=='pdf'&&value.mode==='paginated'&&toggle('翻页时自动进入下一章','autoNextChapter')}{toggle('平滑翻页动画','animated')}
      <div className="shortcut-list"><span>上一页</span><kbd>← / Page Up / Shift Space</kbd><span>下一页</span><kbd>→ / Page Down / Space</kbd><span>目录</span><kbd>Ctrl J</kbd><span>书内查找</span><kbd>Ctrl F</kbd><span>全屏</span><kbd>F11</kbd></div>
    </>}
    <button className="preferences-reset text-button" onClick={()=>onChange({...READER_DEFAULTS})}><RotateCcw size={13}/>恢复阅读器默认设置</button>
  </div>;
}
