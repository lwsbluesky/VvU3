'use strict';
const $ = id => document.getElementById(id);
const invoke = window.__TAURI__?.core?.invoke;
let channels = [], filtered = [], current = null, session = {generation:0,epoch:0};
let activeReplay = null, watching = null;
// current indexes the browsed list. A channel in another source can have
// exactly the same ID, so never use it to infer what the decoder is playing.
function playingChannel(){return channelIndex.get(current)||watching?.channel;}
function retune(route,replay=null){
  const c=playingChannel();
  if(!c?.id)return message('请先选择频道');
  return play(c,route,replay,watching?.source??catalogSource);
}
let catalogClock=0,catalogSource='';
function setReplay(value) {
  activeReplay=value;
  $('return-live').hidden=!value;
  $('view-return').hidden=!value;
}
let starsOnly = false, activePlayback = false, busy = false, pollBusy = false, pollTask = null, pendingTune = 0, lastStatus = null, tuneSerial = 0, guideRevision = -1, catalogRequest = 0;
const rowHeight = 74;
const channelIndex=new Map();
function setText(id,text){const node=$(id);if(node.textContent!==text)node.textContent=text;}
const message = text => setText('message',text);
const errorText = e => typeof e === 'string' ? e : (e?.message || '操作失败');
async function call(command,args={}) { if(!invoke) throw new Error('请从 VvU3 桌面程序打开此界面'); return invoke(command,args); }
async function attempt(fn) { try { return await fn(); } catch(e) { message(errorText(e)); return null; } }
function refreshViewport() {
  if(!invoke) return;
  if(typeof layoutStudio==='function')layoutStudio();
}
function showDialog(id) { $(id).showModal(); refreshViewport(); }
function closeDialog(id) { $(id).close(); refreshViewport(); }
document.querySelectorAll('[data-close]').forEach(b=>b.onclick=()=>closeDialog(b.dataset.close));
document.querySelectorAll('dialog').forEach(d=>d.addEventListener('close',refreshViewport));
new ResizeObserver(refreshViewport).observe($('video-surface'));
window.addEventListener('resize',refreshViewport);
let rowFrame=0,renderedStart=-1,renderedEnd=-1;
function scheduleRows(){
  if(!rowFrame)rowFrame=requestAnimationFrame(()=>{rowFrame=0;renderRows(true);});
}
const savingFavorites=new Set();
async function toggleFavorite(c) {
  if(!c||savingFavorites.has(c.id))return;
  const source=catalogSource;
  savingFavorites.add(c.id);
  try {
    const saved=await call('favorite',{id:c.id});
    const item=channelIndex.get(c.id);
    if(source===catalogSource&&item){item.favorite=saved;filterChannels(false);}
  } finally {savingFavorites.delete(c.id);refreshViewport();}
}
function renderRows(onlyIfMoved=false) {
  const list=$('channel-list'), start=Math.max(0,Math.floor(list.scrollTop/rowHeight)-3), end=Math.min(filtered.length,start+Math.ceil(list.clientHeight/rowHeight)+7);
  if(onlyIfMoved&&start===renderedStart&&end===renderedEnd)return;
  renderedStart=start;renderedEnd=end;
  const frag=document.createDocumentFragment();
  for(let i=start;i<end;i++) {
    const c=filtered[i], row=document.createElement('div');row.className='channel-row'+(c.id===current?' selected':'');row.style.top=(i*rowHeight)+'px';row.setAttribute('role','listitem');row.tabIndex=0;row.title=c.name;row.dataset.channelId=c.id;
    const n=document.createElement('span');n.className='channel-number';n.textContent=String(i+1).padStart(2,'0');
    const avatar=document.createElement('span');avatar.className='channel-avatar';avatar.textContent=Array.from(c.name)[0]||'TV';
    attachLogo(avatar,c);
    const copy=document.createElement('div');copy.className='channel-copy';
    const name=document.createElement('strong');name.textContent=c.name;const group=document.createElement('small');group.textContent=(c.routes>1?`${c.routes} 条线路 · `:'')+(c.now||c.group)+(c.replay?' · 回看':'');group.title=c.group;copy.append(name,group);
    const star=document.createElement('button');star.className='star'+(c.favorite?' on':'');star.textContent=c.favorite?'★':'☆';star.title=c.favorite?'取消收藏':'收藏';star.setAttribute('aria-label',star.title+' '+c.name);
    star.onclick=e=>{e.stopPropagation();attempt(()=>toggleFavorite(c));};
    row.onclick=()=>attempt(()=>playListedChannel(c));row.onkeydown=e=>{if(e.target===row&&(e.key==='Enter'||e.key===' ')){e.preventDefault();attempt(()=>playListedChannel(c));}};
    row.append(n,avatar,copy,star);frag.append(row);
  }
  $('channel-rows').replaceChildren(frag);
}
function filterChannels(reset=true) {
  const q=$('search').value.trim().toLocaleLowerCase(), group=$('group').value;
  filtered=channels.filter(c=>(!starsOnly||c.favorite)&&(!group||c.group===group)&&c.name.toLocaleLowerCase().includes(q));
  $('channel-spacer').style.height=(filtered.length*rowHeight)+'px';$('library-empty').hidden=filtered.length>0;
  if(reset)$('channel-list').scrollTop=0;renderRows();
  planNeighbors(lastStatus);
}
async function loadCatalog(background=false) {
  const serial=++catalogRequest,selection=tuneSerial,wasTuning=!!pendingTune;
  const data=await call('get_catalog');
  if(serial!==catalogRequest)return;
  // An EPG refresh started before a tune must not select the previous channel again.
  if((selection!==tuneSerial||wasTuning||pendingTune)&&catalogSource===data.source_id)data.current=current;
  const sameList=catalogSource===data.source_id&&channels.length===data.channels.length&&channels.every((c,i)=>{
    const next=data.channels[i];return c.id===next.id&&c.name===next.name&&c.group===next.group;
  });
  catalogClock=data.now;catalogSource=data.source_id;
  if(background&&sameList&&guideRevision===data.guide_revision&&current===data.current&&channels.every((c,i)=>{
    const next=data.channels[i];return c.now===next.now&&c.slot?.[0]===next.slot?.[0]&&c.slot?.[1]===next.slot?.[1]&&c.favorite===next.favorite&&c.routes===next.routes&&c.logo===next.logo&&c.replay===next.replay;
  })){
    if(!$('guide-panel').hidden&&$('guide-channel').value)await renderGuide(true);
    return;
  }
  const previous=channels;
  channels=data.channels;current=data.current;guideRevision=data.guide_revision??0;
  channelIndex.clear();for(const channel of channels)channelIndex.set(channel.id,channel);
  if(sameList&&guideChoices===previous)guideChoices=channels;
  if(watching&&watching.source===catalogSource&&watching.channel.id===current&&channelIndex.has(current))watching.channel=channelIndex.get(current);
  $('channel-count').textContent=channels.length.toLocaleString()+' 台';
  if(!sameList||!channels.length){
    const old=$('group').value,options=document.createDocumentFragment();
    options.append(new Option('全部频道',''));
    const groups=[...new Set(channels.map(c=>c.group))].sort();
    for(const g of groups)options.append(new Option(g,g));
    $('group').replaceChildren(options);if(groups.includes(old))$('group').value=old;
  }
  filterChannels(!sameList);
  refreshViewport();
  await syncGuideCatalog(background&&sameList);
}
async function play(c,route=0,replay=null,sourceId=catalogSource) {
  if(!c)throw new Error('频道已变更，请重新选择');
  const serial=++tuneSerial;pendingTune=serial;if(typeof beginLoading==='function')beginLoading();refreshViewport();message(replay?'正在连接回看…':'正在连接频道…');
  let key;
  try {
    const resumeArchive=!!replay&&sourceId!==catalogSource;
    const request=replay&&!resumeArchive?call('replay',{sourceId,id:c.id,start:replay.start,end:replay.end,manual:replay.manual,tvod:replay.tvod,preferred:route}):call('tune',{sourceId,id:c.id,route,resumeArchive});
    // Submit the tune before querying the programme guide, not behind it.
    if(!replay&&sourceId===catalogSource)void attempt(()=>openGuide(c.id,true));
    key=await request;
  } catch(e) {
    if(serial!==tuneSerial)return false;
    const status=await call('status').catch(()=>null);
    if(serial!==tuneSerial)return false;
    pendingTune=0;loadingOverlay.cancel();
    if(['idle','failed'].includes(status?.playback?.phase)){
      activePlayback=false;$('empty-player').hidden=false;updateProgrammeProgress();
    }
    refreshViewport();
    throw e;
  }
  if(serial!==tuneSerial)return false;
  pendingTune=0;session=key;
  showPlayingChannel(c,route,replay?{...replay,id:c.id,route,returnAttempted:false}:null,sourceId);
  refreshViewport();message('正在等待媒体画面');schedulePoll(80);return true;
}
function showPlayingChannel(c,route,replay,source=catalogSource){
  watching=c.id?{source,channel:c}:null;
  current=source===catalogSource?c.id:null;activePlayback=true;
  setReplay(replay);
  updateProgrammeProgress();
  $('now-title').textContent=replay?`回看 · ${c.name} · ${replay.title}`:c.name;$('play-badge').textContent='连接中';$('empty-player').hidden=true;
  $('route').replaceChildren();for(let i=0;i<c.routes;i++){const o=document.createElement('option');o.value=i;o.textContent=`线路 ${i+1}`;$('route').append(o);}$('route').value=route;$('route').hidden=c.routes<2;
  if(replay)$('route').hidden=true;
  for(const row of $('channel-rows').children)row.classList.toggle('selected',row.dataset.channelId===current);
}
async function action(action,value=0) {
  const key=await call('control',{session,action,value});
  if(action==='mute'||action==='volume'){
    if(typeof revealViewControls==='function')revealViewControls();
    return poll(true);
  }
  session=key;
  if(action==='stop'){
    ++tuneSerial;pendingTune=0;loadingOverlay.cancel();subtitleWanted=false;activePlayback=false;
    watching=null;setReplay(null);updateProgrammeProgress();$('empty-player').hidden=false;refreshViewport();
  }
}
let switchCursor=null,neighborDirection=1,neighborTimer;
function adjacent(list,index,delta){
  if(!list.length)return;
  if(index<0)return delta<0?list.at(-1):list[0];
  return list[(index+delta+list.length)%list.length];
}
function switchChannel(delta){
  // Consecutive key presses may arrive before the previous tune resolves.
  const base=pendingTune&&switchCursor?.serial===pendingTune&&switchCursor.source===catalogSource?switchCursor.id:current;
  const next=adjacent(filtered,filtered.findIndex(c=>c.id===base),delta);
  if(!next)return;
  neighborDirection=delta;
  const task=playListedChannel(next);
  switchCursor={id:next.id,serial:pendingTune,source:catalogSource};
  return task;
}
function neighborIds(list,id,direction,mode){
  if(list.length<2||!['direction','both'].includes(mode))return [];
  const index=list.findIndex(c=>c.id===id);
  if(index<0)return [];
  const steps=mode==='both'?[direction,-direction]:[direction];
  return [...new Set(steps.map(step=>adjacent(list,index,step).id))].filter(next=>next!==id);
}
function planNeighbors(data){
  clearTimeout(neighborTimer);
  const cache=data?.neighbors,p=data?.playback;
  if(!cache||cache.mode==='off'||!activePlayback||!current||pendingTune||activeReplay||data.audioOnly||
     watching?.source!==catalogSource||watching.channel.id!==current||extraPanes.length||
     p?.phase!=='playing'||p.buffering||p.paused||p.ended||data.session.generation!==session.generation||data.session.epoch!==session.epoch)return;
  const ids=neighborIds(filtered,current,neighborDirection,cache.mode);
  if(ids.length===cache.planned.length&&ids.every((id,i)=>id===cache.planned[i]))return;
  const request={session,sourceId:catalogSource,current,ids},serial=tuneSerial;
  // Only spend connections once the viewer settles on a channel/filter.
  neighborTimer=setTimeout(()=>{
    if(serial!==tuneSerial||pendingTune||extraPanes.length||catalogSource!==request.sourceId||current!==request.current)return;
    // Standby failures must never overwrite a foreground playback message.
    void call('sync_neighbors',request).catch(()=>{});
  },350);
}
function updateProgrammeProgress(playback,now=Date.now()/1000){
  const bar=$('programme-progress'),c=playingChannel();
  let fraction,title;
  if(activePlayback&&c&&!activeReplay){
    const [start,end]=c?.slot||[];
    if(start<=now&&now<end){
      fraction=(now-start)/(end-start);
      title=`${c.now} · ${guideTime(start)}–${guideTime(end)}`;
    }
  }else if(activePlayback&&playback){
    const duration=playback.duration>0?playback.duration:activeReplay?.end-activeReplay?.start;
    if(duration>0)fraction=playback.position/duration;
    title=activeReplay?.title||'本地媒体';
  }
  bar.hidden=!Number.isFinite(fraction);
  bar.value=bar.hidden?0:Math.max(0,Math.min(1,fraction));
  bar.title=bar.hidden?'':`${title} · ${Math.round(bar.value*100)}%`;
}
function time(value) {const s=Math.floor(Math.max(0,value||0));return `${Math.floor(s/60).toString().padStart(2,'0')}:${(s%60).toString().padStart(2,'0')}`;}
function diagnosticRow(label,value){const dt=document.createElement('dt'),dd=document.createElement('dd');dt.textContent=label;dd.textContent=String(value??'—');$('diagnostics').append(dt,dd);}
function renderDiagnostics(data) {
  const p=data.playback||{};$('diagnostics').replaceChildren();
  const cache=data.neighbors;
  if(cache){
    const mode={off:'关闭',direction:'沿切台方向',both:'上一台和下一台'}[cache.mode];
    diagnosticRow('直播预缓存',cache.mode==='off'?mode:`${mode} · 就绪 ${cache.ready.length} 台 · 准备中 ${cache.loading} 台${cache.hit?' · 本次切台已命中':''}`);
  }
  [['应用版本','2.0.0 · 开发预览'],['播放状态',p.phase||'内核不可用'],['会话代次',`${data.session.generation} / epoch ${data.session.epoch}`],['视频编码',p.codec||'—'],['分辨率',p.width?`${p.width} × ${p.height}`:'—'],['实际硬解',p.hwdec||'尚无信息'],['解码丢帧',p.dropped??'—'],['媒体位置',time(p.position)],['数据模式',data.portable?'便携（当前 Windows 用户保护）':'系统用户目录 · VvU3-V2'],['AI 进程',data.aiEnabled?'已启动':'未启动'],['错误',data.initialError||p.error||'无']].forEach(([a,b])=>diagnosticRow(a,b));
}
function poll(fresh=false) {
  if(!invoke)return Promise.resolve();
  if(pollBusy)return fresh?pollTask.then(()=>poll()):pollTask;
  pollBusy=true;pollTask=readStatus().finally(()=>{pollBusy=false;});return pollTask;
}
async function readStatus() {
  const serial=tuneSerial;
  try {
    const data=await call('status');
    if(serial!==tuneSerial||pendingTune)return;
    if(data.session.generation<session.generation || (data.session.generation===session.generation&&data.session.epoch<session.epoch))return;
    lastStatus=data;session=data.session;
    if(typeof updateLoading==='function')updateLoading(data);
    if(guideRevision>=0 && data.guideRevision!=null && data.guideRevision!==guideRevision){
      clearLogoImages();await loadCatalog();
      if(serial!==tuneSerial||pendingTune)return;
    }
    updateCaptions(data);if(typeof updateStudio==='function')updateStudio(data);
    planNeighbors(data);
    const p=data.playback;$('ai-enabled').checked=data.aiEnabled;setText('storage-mode',data.portable?'便携数据模式':'独立 V2 数据目录');
    if(p){
      const labels={idle:'待播放',loading:'连接中',playing:'播放中',failed:'播放失败'};setText('play-badge',p.paused?'已暂停':p.buffering?'缓冲中':(labels[p.phase]||p.phase));
      setText('position',time(p.position)+(p.duration>0?' / '+time(p.duration):''));setText('pause',p.paused?'▷':'Ⅱ');
      setText('view-pause',p.paused?'继续':'暂停');
      const hw=p.hwdec&&p.hwdec!=='no'?p.hwdec.toUpperCase():'软件解码';setText('decoder',p.phase==='playing'?hw:'LIBMPV');
      if(activePlayback&&p.phase==='playing'){
        const c=playingChannel();
        setText('info-title',activeReplay?.title||c?.now||c?.name||'本地媒体');
        setText('info-description',activeReplay?`${c?.name} · ${dateKey(activeReplay.start)} ${guideTime(activeReplay.start)}–${guideTime(activeReplay.end)}`:c?.group||'正在播放本地媒体');
        message(p.buffering?'等待缓冲…':activeReplay?'正在回看':'正在播放');
      }
      if(activePlayback&&p.phase==='failed'){
        activePlayback=false;$('empty-player').hidden=false;
        message(activeReplay?.canUseTvod&&!activeReplay.tvod?'回看失败，可在节目单勾选「使用 TVOD 路径」后重试':p.error||'媒体播放失败');refreshViewport();
      }
      if(p.ended&&activeReplay&&!activeReplay.returnAttempted&&!pendingTune){
        const c=playingChannel();
        if(c){
          // EOF persists across polls. On failure leave manual return available.
          activeReplay.returnAttempted=true;
          void attempt(()=>retune(activeReplay.route??0));
        }
      }
    }
    updateProgrammeProgress(p);
    if(data.initialError)message(data.initialError);
    if($('diagnostics-dialog').open)renderDiagnostics(data);
  }catch(e){message(errorText(e));}
}
// Cancel even a hidden guide's outstanding requests before showing the next source.
function resetSourceView(browse=false){
  ++catalogRequest;clearLogoImages();resetGuideSource();
  clearTimeout(neighborTimer);switchCursor=null;neighborDirection=1;
  if(!browse){
    ++tuneSerial;pendingTune=0;activePlayback=false;subtitleWanted=false;watching=null;
    setReplay(null);loadingOverlay.cancel();
    if(typeof resetPanes==='function')resetPanes();
  }
  current=null;channels=[];filtered=[];channelIndex.clear();
  catalogClock=0;catalogSource='';updateProgrammeProgress();
  if(starsOnly){starsOnly=false;$('all-filter').classList.add('active');$('star-filter').classList.remove('active');}
  $('channel-rows').replaceChildren();$('search').value='';$('group').value='';
  if(browse&&(activePlayback||pendingTune||activeReplay))return;
  $('route').replaceChildren();$('route').hidden=true;
  $('now-title').textContent='选择频道，开始观看';$('play-badge').textContent='待播放';
  $('info-title').textContent='暂无节目信息';$('info-description').textContent='选择频道开始观看。';
  $('position').textContent='00:00';$('decoder').textContent='LIBMPV';$('empty-player').hidden=false;
}
async function importJob(fn) {
  if(busy)return;busy=true;$('import-result').textContent='正在导入…';
  const buttons=[...$('import-dialog').querySelectorAll('button')];buttons.forEach(b=>b.disabled=true);
  try{const count=await fn();if(count===null){$('import-result').textContent='已取消';return;}resetSourceView(true);await Promise.all([loadCatalog(),loadSources()]);closeDialog('import-dialog');message(`已导入 ${count} 个频道`);}
  catch(e){$('import-result').textContent=errorText(e);message(errorText(e));}
  finally{busy=false;buttons.forEach(b=>b.disabled=false);refreshViewport();}
}
$('search').oninput=()=>filterChannels();$('group').onchange=()=>filterChannels();$('channel-list').onscroll=scheduleRows;
new ResizeObserver(scheduleRows).observe($('channel-list'));
$('all-filter').onclick=()=>{starsOnly=false;$('all-filter').classList.add('active');$('star-filter').classList.remove('active');filterChannels();};
$('star-filter').onclick=()=>{starsOnly=true;$('star-filter').classList.add('active');$('all-filter').classList.remove('active');filterChannels();};
['import-open','empty-import'].forEach(id=>$(id).onclick=()=>showDialog('import-dialog'));
$('import-text').onclick=()=>importJob(()=>call('import_text',{text:$('playlist-text').value}));
$('import-url').onclick=()=>importJob(()=>call('import_url',{url:$('source-url').value.trim()}));
$('import-file').onclick=()=>importJob(()=>call('import_file'));
$('legacy-import').onclick=()=>attempt(async()=>{const count=await call('import_legacy');if(count!==null){resetSourceView(true);await Promise.all([loadCatalog(),loadSources()]);message(`已迁移当前方案的 ${count} 个频道与收藏；节目单和 AI 配置仍保留在旧版`);}});
$('open-media').onclick=()=>attempt(async()=>{const ok=await call('open_media');if(ok){loadingOverlay.cancel();showPlayingChannel({id:null,name:'本地媒体',routes:1},0,null);refreshViewport();await poll(true);}});
$('pause').onclick=()=>attempt(()=>action('pause'));$('stop').onclick=()=>attempt(()=>action('stop'));$('mute').onclick=()=>attempt(()=>action('mute'));
$('previous').onclick=()=>attempt(()=>switchChannel(-1));$('next').onclick=()=>attempt(()=>switchChannel(1));
$('route').onchange=()=>attempt(()=>retune(Number($('route').value)));
$('fullscreen').onclick=()=>attempt(toggleFullscreen);$('diagnostics-open').onclick=()=>{if(lastStatus)renderDiagnostics(lastStatus);showDialog('diagnostics-dialog');};
$('ai-open').onclick=()=>showDialog('ai-dialog');$('live-tab').onclick=()=>document.querySelectorAll('dialog[open]').forEach(d=>d.close());
$('ai-enabled').onchange=()=>attempt(async()=>{await call('ai_enable',{enabled:$('ai-enabled').checked});await poll();});
$('translate').onclick=async()=>{const b=$('translate');b.disabled=true;$('ai-result').textContent='处理中…';try{$('ai-result').textContent=await call('ai_translate',{text:$('ai-text').value});}catch(e){$('ai-result').textContent=errorText(e);}finally{b.disabled=false;}};
document.addEventListener('keydown',e=>{
  if(document.querySelector('dialog[open]')||(/INPUT|TEXTAREA|SELECT/.test(e.target.tagName)&&e.target.type!=='range'))return;
  if(e.target.type==='range'&&e.key.startsWith('Arrow'))return;
  if(e.repeat&&['KeyM','KeyF','F11'].includes(e.code))return;
  if(e.key===' '&&e.target.tagName==='BUTTON')return;
  const actions={' ':()=>action('pause'),m:()=>action('mute'),M:()=>action('mute'),f:()=>toggleFullscreen(),F:()=>toggleFullscreen(),F11:()=>toggleFullscreen(),ArrowUp:()=>switchChannel(-1),ArrowDown:()=>switchChannel(1),ArrowLeft:()=>action('seek',-10),ArrowRight:()=>action('seek',10)};
  const key=({KeyF:'f',KeyM:'m'})[e.code]||e.key;
  if(actions[key]){e.preventDefault();attempt(actions[key]);}
});
document.addEventListener('DOMContentLoaded',()=>attempt(async()=>{
  // The native preview only handles two actions. Hand input to the real UI
  // after first paint, even if the catalog or programme guide is still busy.
  const catalog=attempt(loadCatalog).then(()=>performance.mark('catalog-ready'));
  let done=false;
  const finish=async()=>{
    if(done)return;done=true;
    document.body.classList.remove('booting');
    const Channel=window.__TAURI__?.core?.Channel;
    const onVideoClick=Channel?new Channel():null;
    if(onVideoClick)onVideoClick.onmessage=videoClick;
    const startup=await call('finish_startup',{onVideoClick});
    // The native panel covered the WebView until now. Start the visible
    // interval here, without postponing input or a tune requested at startup.
    if(!tuneSerial&&!startup?.action&&!activePlayback)loadingOverlay.startup();
    if(startup?.visible_at)performance.mark('native-visible',{detail:startup.visible_at});
    pumpLogos();
    if(startup?.action==='add')$('import-open').click();
    await catalog;void poll();
    if(startup?.action&&startup.action!=='add'&&!tuneSerial)await play(channels.find(c=>c.id===startup.action));
  };
  requestAnimationFrame(()=>requestAnimationFrame(()=>attempt(finish)));
  setTimeout(()=>attempt(finish),600); // Minimized windows can suspend animation frames.

}));
let pollTimer;
function schedulePoll(delay){
  if(pollTimer)clearTimeout(pollTimer);
  pollTimer=setTimeout(async()=>{
    pollTimer=null;await poll();
    if(pollTimer)return;
    const connecting=activePlayback&&lastStatus?.playback?.phase==='loading';
    schedulePoll(connecting?180:activePlayback||$('diagnostics-dialog').open?750:2500);
  },delay);
}
schedulePoll(750);
setInterval(()=>{if(channels.length||sourceData?.selected)void attempt(()=>loadCatalog(true));},60000);
