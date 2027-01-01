'use strict';
function dialog(id,title,html,wide=false){const d=document.createElement('dialog');d.id=id;if(wide)d.className='wide-dialog';d.innerHTML='<div class="dialog-title"><h2>'+title+'</h2><button type="button" data-dismiss aria-label="关闭">×</button></div>'+html;d.querySelector('[data-dismiss]').onclick=()=>closeDialog(id);d.addEventListener('close',refreshViewport);document.body.append(d);return d;}
function field(id,label,type='text',value=''){return '<label>'+label+'<input id="'+id+'" type="'+type+'" value="'+value+'"></label>';}
function selectField(id,label,options){return '<label>'+label+'<select id="'+id+'">'+options.map(o=>'<option value="'+o[0]+'">'+o[1]+'</option>').join('')+'</select></label>';}
function checkField(id,label,checked=false){return '<label class="switch-row">'+label+'<input type="checkbox" id="'+id+'" '+(checked?'checked':'')+'></label>';}
// Capture the initiating event before IPC or the long-press timer. Keyboard
// activation belongs to the focused control, not to the last mouse position.
function menuAnchor(el,event){
  const r=el.getBoundingClientRect();
  const point=event && (event.type!=='click'||event.detail)
    ? [event.clientX,event.clientY] : [r.left+r.width/2,r.bottom];
  return point.map(v=>Math.round(v*devicePixelRatio));
}
let menuOpen=false;
async function chooseMenu(name,args){
  if(menuOpen)return '';
  menuOpen=true;
  try{return await call(name,args);}finally{menuOpen=false;}
}
for(const id of ['import-open','empty-import'])$(id).onclick=e=>attempt(async()=>{
  const kind=await chooseMenu('source_menu',{anchor:menuAnchor($(id),e)});
  if(kind)await openSource(kind);
});
$('clear-channels').onclick=()=>attempt(async()=>{if(!confirm('清空当前直播源中的频道？刷新也不会恢复已删除的频道。'))return;await call('clear_channels');resetSourceView();await Promise.all([loadSources(),loadCatalog()]);refreshViewport();});

async function showChannelMenu(c,anchor){const command=await chooseMenu('channel_menu',{anchor,favorite:c.favorite,playing:c.id===current&&activePlayback});if(command==='play')await playListedChannel(c);if(command==='pause'){if(c.id!==current)await play(c);else await action('pause');}if(command==='favorite')await toggleFavorite(c);if(command==='delete'){await call('delete_channel',{id:c.id});if(c.id===current){watching=null;setReplay(null);subtitleWanted=false;activePlayback=false;++tuneSerial;pendingTune=0;loadingOverlay.cancel();$('empty-player').hidden=false;}await loadCatalog();await loadSources();refreshViewport();}if(command==='add')await addPane(c);if(command==='guide')await openGuide(c.id);}
// Delegate to the list: a virtualized row may disappear before pointerup.
const channelRows=$('channel-rows');
let press=null,suppressClick=null;
function cancelPress(){
  if(press)clearTimeout(press.timer);
  press=null;
}
function menuChannel(row,anchor=menuAnchor(row)){
  const c=channels.find(c=>c.id===row.dataset.channelId);
  if(c)void attempt(()=>showChannelMenu(c,anchor));
}
channelRows.addEventListener('contextmenu',e=>{
  const row=e.target.closest('.channel-row');
  if(!row)return;
  e.preventDefault();cancelPress();menuChannel(row,menuAnchor(row,e));
});
channelRows.addEventListener('pointerdown',e=>{
  cancelPress();suppressClick=null;
  const row=e.target.closest('.channel-row');
  if(!row||e.button!==0||e.target.closest('button')||menuOpen)return;
  const anchor=menuAnchor(row,e);
  press={x:e.clientX,y:e.clientY,timer:setTimeout(()=>{
    press=null;
    if(!row.isConnected||document.querySelector('dialog[open]'))return;
    suppressClick=row;menuChannel(row,anchor);
  },650)};
});
document.addEventListener('pointermove',e=>{
  if(press&&Math.hypot(e.clientX-press.x,e.clientY-press.y)>10)cancelPress();
});
for(const event of ['pointerup','pointercancel','pointerdown'])document.addEventListener(event,cancelPress,true);
channelRows.addEventListener('pointerleave',cancelPress);
window.addEventListener('blur',cancelPress);
channelRows.addEventListener('click',e=>{
  if(suppressClick?.contains(e.target)&&e.detail){e.preventDefault();e.stopImmediatePropagation();}
  suppressClick=null;
},true);
channelRows.addEventListener('keydown',e=>{
  const row=e.target.closest('.channel-row');
  if(row&&(e.key==='ContextMenu'||(e.shiftKey&&e.key==='F10'))){e.preventDefault();menuChannel(row);}
});
document.addEventListener('contextmenu',e=>e.preventDefault());

function animationMarkup(){return '<div class="brand-animation" role="status" aria-live="polite"><img class="companion" src="companion.svg" alt="VVU3，陪伴每一天！"><span class="loading-label">正在准备播放器…</span></div>';}
const surface=$('video-surface');
const primarySlot=document.createElement('div');
primarySlot.id='primary-slot';primarySlot.className='video-slot';
while(surface.firstChild)primarySlot.append(surface.firstChild);
const primaryCell=document.createElement('section');
primaryCell.className='video-cell primary-cell';
primaryCell.innerHTML=`<div class="pane-heading">
  <span class="pane-badge" id="pane-badge">已选</span><span id="pane-main-title"></span>
  <button id="pane-zoom" title="放大当前画面，也可双击画面">放大</button>
  <button id="pane-fullscreen" title="全屏播放当前画面">全屏</button>
</div>`;
primaryCell.append(primarySlot);surface.append(primaryCell);
primarySlot.insertAdjacentHTML('beforeend','<span id="record-indicator" aria-label="正在录制" hidden></span>');
primarySlot.insertAdjacentHTML('beforeend',animationMarkup());
let extraPanes=[],isLoading=false,settingsView=null,windowBusy=false;
let zoomed=false,paneWork=Promise.resolve(),paneRevision=0;
const paneSelections=new Map();
let lastVideoLayout='',layoutRetry=0;
const loadingOverlay=createLoadingOverlay({
  onChange(visible){
    isLoading=visible;
    primarySlot.classList.toggle('waiting',visible);
    primarySlot.setAttribute('aria-busy',String(visible));
    if(activePlayback)refreshViewport();
  }
});
function layoutStudio(){
  if(!invoke)return;
  const dpr=devicePixelRatio||1;
  const rect=e=>{const r=e.getBoundingClientRect();return{x:Math.round(r.left*dpr),y:Math.round(r.top*dpr),width:Math.round(r.right*dpr)-Math.round(r.left*dpr),height:Math.round(r.bottom*dpr)-Math.round(r.top*dpr)};};
  // Native children cover the WebView. Omitting background slots actually
  // hides those windows, not just the HTML under them.
  const slots=zoomed||cinema?[primarySlot]:[...surface.querySelectorAll('.video-slot')];
  const rects=slots.map(rect);
  const showMain=videoReady()&&!isLoading;
  const visible=(showMain||slots.length>1)&&!document.querySelector('dialog[open]');
  const close=$('view-close');
  close.hidden=!cinema||viewControls.hidden;
  const star=$('view-favorite'), channel=channelIndex.get(current);
  star.hidden=close.hidden||!showMain||!channel||!!pendingTune;
  if(!star.hidden){
    const label=(channel.favorite?'取消收藏':'收藏')+' '+channel.name;
    star.title=label;star.setAttribute('aria-label',label);
    star.setAttribute('aria-pressed',String(!!channel.favorite));
  }
  const overlay=viewControls.hidden?null:rect(viewControls);
  const closeButton=close.hidden?null:rect(close);
  const notice=$('programme-notices').hidden?null:rect($('programme-notices'));
  const recordingNotice=$('record-notice').hidden?null:rect($('record-notice'));
  const recordingBadge=$('record-indicator').hidden?null:rect($('record-indicator'));
  const layout={generation:session.generation,rects,visible,showMain,fitClient:cinema,overlay,notice,closeButton,recordingNotice,recordingBadge};
  const key=JSON.stringify(layout);
  if(key===lastVideoLayout)return;
  lastVideoLayout=key;
  clearTimeout(layoutRetry);
  call('layout_videos',layout).then(applied=>{
    if(applied!==false||key!==lastVideoLayout)return;
    lastVideoLayout='';layoutRetry=setTimeout(refreshViewport,50);
  }).catch(e=>{if(key===lastVideoLayout)lastVideoLayout='';message(errorText(e));});
}
// Windows delivers down before double-click. Resolve both against the same
// stable video ID, even though the first click may promote that player.
function paneTask(task){
  const next=paneWork.then(task);
  paneWork=next.catch(()=>{});
  return next;
}
function identifyCell(cell,videoId){
  cell.dataset.videoId=videoId;
  cell.style.order=videoId;
}
function setZoom(value){
  zoomed=!!value&&extraPanes.length>0;
  surface.classList.toggle('zoomed',zoomed);
  const button=$('pane-zoom');
  button.textContent=zoomed?'返回多画面':'放大';
  button.title=zoomed?'返回多画面 (Esc)':'放大当前画面，也可双击画面';
  button.setAttribute('aria-pressed',String(zoomed));
  refreshViewport();
}
$('pane-zoom').onclick=()=>setZoom(!zoomed);
$('pane-fullscreen').onclick=()=>attempt(toggleFullscreen);
function secondaryCell(pane){
  const cell=document.createElement('section');cell.className='video-cell secondary-cell';
  identifyCell(cell,pane.videoId);
  cell.innerHTML=`<div class="pane-heading"><span></span>
    <button class="pane-select" title="选中并切换声音">选择</button>
    <button class="pane-enlarge" title="选中并放大，也可双击画面">放大</button>
    <button class="pane-close" title="关闭画面">×</button></div><div class="video-slot"></div>`;
  const name=cell.querySelector('span');name.textContent=name.title=pane.name;
  const close=cell.querySelector('.pane-close');close.setAttribute('aria-label','关闭 '+pane.name);
  close.onclick=()=>attempt(()=>paneTask(async()=>{
    const p=extraPanes.find(v=>v.videoId===pane.videoId);
    if(!p)return;
    await call('multi_close',{index:p.index,videoId:p.videoId});
    await readPanes();
  }));
  cell.querySelector('.pane-select').onclick=()=>videoClick({videoId:pane.videoId});
  cell.querySelector('.pane-enlarge').onclick=()=>videoClick({videoId:pane.videoId,double:true});
  return cell;
}
function renderPanes(panes){
  extraPanes=panes;
  for(const cell of surface.querySelectorAll('.secondary-cell'))cell.remove();
  for(const pane of panes)surface.append(secondaryCell(pane));
  for(const id of paneSelections.keys())if(!panes.some(p=>p.videoId===id))paneSelections.delete(id);
  surface.classList.toggle('multi',!!panes.length);
  $('multi-exit').hidden=$('view-multi-exit').hidden=!panes.length;
  surface.dataset.count=panes.length+1;
  primaryCell.classList.toggle('selected',!!panes.length);
  primaryCell.setAttribute('aria-current',String(!!panes.length));
  setText('pane-main-title',playingChannel()?.name||'本地媒体');
  lastVideoLayout='';setZoom(zoomed);
}
function resetPanes(){
  ++paneRevision;
  if(extraPanes.length)renderPanes([]);
}
async function readPanes(){
  const revision=paneRevision,panes=await call('multi_status');
  if(revision!==paneRevision)return;
  if(panes.length===extraPanes.length&&panes.every((p,i)=>p.videoId===extraPanes[i].videoId&&p.id===extraPanes[i].id))return;
  if(panes.length>extraPanes.length)zoomed=false;
  renderPanes(panes);
}
function refreshMulti(){return paneTask(readPanes);}
function addPane(c){
  const revision=paneRevision;
  return paneTask(async()=>{
    if(revision!==paneRevision)return;
    if(!activePlayback)await play(c);
    else await call('multi_add',{id:c.id});
    await readPanes();
  });
}
function exitMulti(){
  return paneTask(async()=>{
    if(!extraPanes.length)return;
    await call('multi_exit');
    resetPanes();
    message('已退出多路播放，保留选中画面');
  });
}
for(const id of ['multi-exit','view-multi-exit'])$(id).onclick=()=>attempt(exitMulti);
async function selectPane(videoId){
  if(!extraPanes.length||videoId===Number(primaryCell.dataset.videoId))return true;
  const target=extraPanes.find(p=>p.videoId===videoId);
  if(!target||pendingTune)return false;
  const revision=paneRevision;
  if(!primaryCell.dataset.videoId)identifyCell(primaryCell,(await call('status')).videoId);
  const oldId=Number(primaryCell.dataset.videoId);
  const old=playingChannel();
  const previous={videoId:oldId,index:target.index,id:old?.id||'',name:old?.name||'本地媒体',source:watching?.source??catalogSource,routes:old?.routes??1};
  const selection={route:Number($('route').value||0),replay:activeReplay};
  const next=paneSelections.get(videoId);
  const key=await call('multi_focus',{index:target.index,videoId});
  if(revision!==paneRevision)return false;
  ++tuneSerial;++catalogRequest;session=key;
  loadingOverlay.cancel();
  paneSelections.set(oldId,selection);
  identifyCell(primaryCell,videoId);
  const c=(target.source===catalogSource&&channelIndex.get(target.id))||{id:target.id||null,name:target.name,routes:target.routes||1};
  showPlayingChannel(c,next?.route??0,next?.replay??null,target.source);
  renderPanes(extraPanes.map(p=>p===target?previous:p));
  if(current)void attempt(()=>followGuide(current,!activeReplay));
  await poll(true);
  return true;
}
async function playListedChannel(c){
  if(channelsOpen)setChannelsOpen(false);
  if(!extraPanes.length)return play(c);
  // Decide after any earlier promotion, not against a stale list of panes.
  return paneTask(()=>{
    const existing=extraPanes.find(p=>p.source===catalogSource&&p.id===c.id);
    return existing&&current!==c.id?selectPane(existing.videoId):play(c);
  });
}
const picker=dialog('multi-dialog','添加画面 · 最多四路','<p class="muted">单击画面切换声音和字幕，双击放大，再次双击全屏。每个画面占用一路播放连接。</p><input id="multi-search" placeholder="搜索频道"><div id="multi-channels" class="picker-list"></div>');
function drawMultiPicker(){const q=$('multi-search').value.toLowerCase();const list=$('multi-channels');list.replaceChildren();for(const c of channels.filter(c=>c.name.toLowerCase().includes(q)).slice(0,200)){const b=document.createElement('button');b.textContent=c.name;b.onclick=()=>attempt(async()=>{await addPane(c);closeDialog('multi-dialog');});list.append(b);}}
$('multi-pick').onclick=()=>{drawMultiPicker();showDialog('multi-dialog');};$('multi-search').oninput=drawMultiPicker;
$('listen-only').onclick=()=>attempt(async()=>{await call('audio_only',{enabled:!lastStatus?.audioOnly});await poll(true);});
primarySlot.insertAdjacentHTML('beforeend','<div class="listening-art"><span>♫</span><h2>正在收听电视</h2><p>关闭画面，让声音陪伴你。</p></div>');
function updateStudio(data){
  const audioChanged=primarySlot.classList.contains('listening')!==!!data.audioOnly;
  if(audioChanged)lastVideoLayout='';
  primarySlot.classList.toggle('listening',!!data.audioOnly);
  setText('listen-only',data.audioOnly?'恢复画面':'只听声音');
  $('record-toggle').checked=!!settingsView?.record_captions;
  if(data.videoId!=null&&Number(primaryCell.dataset.videoId)!==data.videoId)identifyCell(primaryCell,data.videoId);
  setText('pane-main-title',playingChannel()?.name||'本地媒体');
  if(data.playback)syncSound(data.playback);
  updateLanguageNotice(data.captions);
  if(audioChanged)refreshViewport();
}

// Both toolbars reflect libmpv's actual output, including keyboard changes.
const volumeSliders=[$('volume'),$('view-volume')];
let sliding=null;
function syncSound({muted,volume}){
  const silent=!!muted||volume===0;
  for(const button of [$('mute'),$('view-mute')]){
    const label=silent?'恢复声音':'静音';
    button.setAttribute('aria-pressed',String(silent));
    button.setAttribute('aria-label',label);button.title=label+' (M)';
  }
  if(!sliding&&Number.isFinite(volume))for(const input of volumeSliders)input.value=volume;
  setText('pane-badge',silent?'已选 · 静音':'已选 · 有声');
}
for(const input of volumeSliders){
  input.oninput=()=>{
    sliding=input;
    for(const other of volumeSliders)if(other!==input)other.value=input.value;
    if(cinema)revealViewControls();
  };
  input.onchange=()=>attempt(async()=>{
    const value=Number(input.value);sliding=null;
    await action('volume',value);
  });
  input.onpointercancel=input.onblur=()=>{if(sliding===input)sliding=null;};
}
const viewControls=$('view-controls');
let channelsOpen=false;
function setChannelsOpen(open){
  channelsOpen=!!open&&cinema&&!floating;
  resetCursorTimer();
  document.body.classList.toggle('channels-open',channelsOpen);
  $('view-channels').setAttribute('aria-expanded',String(channelsOpen));
  if(channelsOpen){
    hideViewControls();
    const i=filtered.findIndex(c=>c.id===current),list=$('channel-list');
    if(i>=0)list.scrollTop=Math.max(0,i*rowHeight-(list.clientHeight-rowHeight)/2);
    renderRows();$('search').focus();
  }else{
    if($('channel-sidebar').contains(document.activeElement))document.activeElement.blur();
    revealViewControls();
  }
  refreshViewport();
}
$('view-favorite').onclick=()=>{
  if(!cinema||!activePlayback||pendingTune)return;
  revealViewControls();void attempt(()=>toggleFavorite(channelIndex.get(current)));
};
$('view-channels').onclick=()=>setChannelsOpen(!channelsOpen);
$('close-channels').onclick=()=>setChannelsOpen(false);

let cinema=false, floating=false, borderless=false, controlsTimer=0, pointerPosition, pointerBusy=false, pointerTimer;
let windowWork=Promise.resolve(), pendingWindowChanges=0;
// The WebView and the native video host cover different parts of the screen.
// Use one inactivity deadline, independent of the toolbar's hover timeout.
let cursorTimer=0;
function setCursorIdle(idle){
  const classes=document.body.classList;
  if(classes.contains('cursor-idle')===idle)return;
  classes.toggle('cursor-idle',idle);
  if(invoke)void attempt(()=>call('video_cursor',{hidden:idle}));
}
function resetCursorTimer(arm=true){
  clearTimeout(cursorTimer);
  setCursorIdle(false);
  if(!arm||!cinema||floating||channelsOpen||document.querySelector('dialog[open]'))return;
  cursorTimer=setTimeout(()=>{
    if(!sliding&&!document.querySelector('dialog[open]'))setCursorIdle(true);
  },3000);
}
function pointerMoved(){
  if(!cinema)return;
  resetCursorTimer();
  revealViewControls();
}
function hideViewControls(){
  clearTimeout(controlsTimer);
  viewControls.hidden=true;
  refreshViewport();
}
function revealViewControls(){
  if(!cinema||channelsOpen)return;
  clearTimeout(controlsTimer);
  controlsTimer=setTimeout(()=>{
    if(sliding||$('view-close').matches(':hover')||viewControls.matches(':hover'))revealViewControls();
    else hideViewControls();
  },2600);
  if(viewControls.hidden){viewControls.hidden=false;refreshViewport();}
}
function changeWindow(change){
  pendingWindowChanges++;
  windowBusy=true;
  const work=windowWork.then(()=>updateWindow(change));
  windowWork=work.catch(()=>{});
  return work.finally(()=>{windowBusy=--pendingWindowChanges>0;});
}
async function updateWindow(change){
  let mode=await call('window_mode');
  if(change){await change(mode);mode=await call('window_mode');}
  // Only fullscreen and the small floating window share the video-only UI.
  const small=!!mode.floating, viewing=!!mode.fullscreen||small;
  borderless=mode.decorated===false;
  $('picture-only').textContent=borderless?'恢复边框':'无边框';
  if(viewing!==cinema||small!==floating){
    cinema=viewing;floating=small;
    clearInterval(pointerTimer);
    if(viewing)pointerTimer=setInterval(checkViewPointer,100);
    if(channelsOpen)setChannelsOpen(false);
    pointerPosition=undefined;
    resetCursorTimer();
    document.body.classList.toggle('cinema',viewing);
    document.body.classList.toggle('floating',floating);
    $('exit-cinema').textContent=floating?'恢复窗口':'回到正常模式';
    surface.setAttribute('aria-label',floating?'小窗置顶，拖动画面移动，双击或按 Esc 恢复窗口':'视频画面，双击切换全屏');
    hideViewControls();
    if(viewing)revealViewControls();
  }
  for(const id of ['pin-window','view-pin']){
    $(id).setAttribute('aria-pressed',String(!!mode.alwaysOnTop));
    $(id).textContent=mode.alwaysOnTop?'取消置顶':'置顶';
  }
}
let windowCheck;
function syncWindow(){
  clearTimeout(windowCheck);
  windowCheck=setTimeout(()=>{if(invoke&&!windowBusy)void attempt(()=>changeWindow());},90);
}
window.addEventListener('resize',syncWindow);
window.addEventListener('focus',syncWindow);
function toggleFullscreen(){return changeWindow(async mode=>{
  if(mode.floating)await call('set_floating',{enabled:false});
  await call('fullscreen');
});}
function videoClick({videoId,double=false}){
  if(menuOpen||document.querySelector('dialog[open]'))return;
  // Native video clicks do not change the WebView's focused channel/button.
  cancelEnter();
  resetCursorTimer();
  surface.focus({preventScroll:true});
  if(channelsOpen){setChannelsOpen(false);return;}
  if(floating){if(double)$('exit-cinema').click();return;}
  if(!extraPanes.length){if(double)void attempt(toggleFullscreen);return;}
  void attempt(()=>paneTask(async()=>{
    if(!await selectPane(videoId)||!double)return;
    if(!cinema&&!zoomed)setZoom(true);
    else await toggleFullscreen();
  }));
}
// Uncovered slots (audio only, loading) use the same gestures. Buttons stay
// separate so a double click on a toolbar never changes the window mode.
for(const type of ['click','dblclick'])surface.addEventListener(type,e=>{
  if(e.button!==0||e.target.closest('button,input,select,a'))return;
  const cell=e.target.closest('.video-cell');if(!cell)return;
  if(type==='dblclick'&&!e.target.closest('.video-slot'))return;
  e.preventDefault();videoClick({videoId:Number(cell.dataset.videoId),double:type==='dblclick'});
});
for(const id of ['float-window','view-floating'])$(id).onclick=()=>attempt(()=>changeWindow(()=>call('set_floating',{enabled:true})));
// During startup or audio-only playback there is no native video to drag.
document.addEventListener('mousedown',e=>{
  if(!floating||e.button!==0||e.detail>1||e.target.closest('button,input,select,a,dialog'))return;
  if(!e.target.closest('#view-drag,.video-slot'))return;
  e.preventDefault();void attempt(()=>call('drag_floating'));
});
$('picture-only').onclick=()=>attempt(()=>changeWindow(mode=>call('picture_only',{enabled:mode.decorated!==false})));
for(const id of ['pin-window','view-pin'])$(id).onclick=()=>attempt(()=>changeWindow(mode=>call('always_on_top',{enabled:!mode.alwaysOnTop})));
$('view-close').onclick=()=>attempt(()=>call('close_player'));
$('exit-cinema').onclick=()=>attempt(()=>changeWindow(async mode=>{
  if(mode.floating)await call('set_floating',{enabled:false});
  else if(mode.fullscreen)await call('fullscreen');
}));
for(const [from,to] of [['view-previous','previous'],['view-next','next'],['view-pause','pause'],['view-mute','mute'],['view-return','return-live']])
  $(from).onclick=()=>{revealViewControls();$(to).click();};
new ResizeObserver(refreshViewport).observe(viewControls);
new ResizeObserver(refreshViewport).observe($('record-notice'));
new ResizeObserver(refreshViewport).observe($('record-indicator'));
document.addEventListener('pointermove',pointerMoved);
document.addEventListener('pointerdown',()=>resetCursorTimer(),true);
document.addEventListener('pointerup',()=>resetCursorTimer(),true);
window.addEventListener('blur',()=>resetCursorTimer(false));
window.addEventListener('focus',()=>resetCursorTimer());
document.querySelectorAll('dialog').forEach(d=>d.addEventListener('close',()=>resetCursorTimer()));
document.addEventListener('keydown',e=>{
  if(document.querySelector('dialog[open]'))return;
  if(e.key==='Escape'&&channelsOpen){e.preventDefault();setChannelsOpen(false);if(!cinema)return;}
  if(e.key==='Escape'&&!cinema&&zoomed){e.preventDefault();setZoom(false);return;}
  if(!cinema){if(borderless&&e.key==='Escape')$('picture-only').click();return;}
  if(e.key==='Escape'){e.preventDefault();$('exit-cinema').click();}
  if(e.key==='Tab')revealViewControls();
});
async function checkViewPointer(){
  if(!cinema||!invoke||pointerBusy)return;
  pointerBusy=true;
  try{
    const point=await call('view_pointer');
    if(!cinema)return;
    if(point&&point.join()!==pointerPosition?.join())pointerMoved();
    if(!point&&pointerPosition){resetCursorTimer(false);hideViewControls();}
    pointerPosition=point;
  }catch{pointerPosition=null;}
  finally{pointerBusy=false;}
}
$('reconnect').onclick=()=>attempt(()=>retune(Number($('route').value||0),activeReplay));
const clockFormat=new Intl.DateTimeFormat('zh-CN',{hour:'2-digit',minute:'2-digit',hour12:false});
function updateClock(){setText('clock',clockFormat.format(new Date()));setTimeout(updateClock,60000-Date.now()%60000);}
updateClock();

const modelLanguages=[['zh','中文'],['en','英语'],['ja','日语'],['ko','韩语'],['de','德语'],['fr','法语'],['es','西班牙语']];
const senseModel=['sensevoice','SenseVoice · 中英日韩粤 · 约 240 MB'];
const settingsSection=document.createElement('section');settingsSection.id='extended-settings';settingsSection.innerHTML=[
 '<div id="offline-options">',
 selectField('setting-offline_model','默认离线模型',[senseModel,['tiny','Tiny 多语 · 约 78 MB'],['base','Base 多语 · 推荐 · 约 148 MB'],['small','Small 多语 · 约 488 MB'],['tiny.en','Tiny 英语专用 · 约 78 MB'],['base.en','Base 英语专用 · 约 148 MB']]),
 '<p class="muted">各语言单独选择的模型优先于默认值。普通话或粤语推荐 SenseVoice，英语新闻可选 Tiny 多语或 Base。未下载时请在下方点“下载”。</p>',
 '<button type="button" class="outline" id="news-preset">中英新闻推荐设置</button><p id="news-help" class="muted" role="status"></p><div class="settings-grid">',
 ...modelLanguages.map(([lang,label])=>selectField('model-'+lang,label+'模型覆盖',[
    ['','跟随默认'],...(['zh','en','ja','ko'].includes(lang)?[senseModel]:[]),
    ['tiny','Tiny 多语'],['base','Base 多语'],['small','Small 多语'],
    ...(lang==='en'?[['tiny.en','Tiny 英语专用'],['base.en','Base 英语专用']]:[])])),
 '</div><div id="models-status"></div><p class="muted" id="models-feedback" role="status"></p></div>',selectField('setting-language_action','语言不匹配提醒',[['prompt','右上角提示，手动切换'],['auto','提示后 5 秒自动切换'],['dismiss','提示 5 秒后关闭'],['off','关闭语言检测提示']]),
 '<p class="muted">优先按你指定的语言和模型识别。约每 4 个音频片段探测一次语言，两次结果一致才建议切换；在线探测需要服务支持 verbose_json，可能增加请求费用。无语音、短句或服务缓慢时不保证一分钟内判断。英语专用模型无法检测其他语言，请用多语模型。</p>',
].join('');
$('recognition-options').append(settingsSection);
$('news-preset').onclick=()=>{
  $('setting-offline_model').value='sensevoice';
  $('model-zh').value='sensevoice';
  $('model-en').value='tiny';
  $('news-help').textContent='已选中文 SenseVoice、英语 Tiny 多语。请在下方下载缺少的模型后保存。上方原声语言填 zh 或 en；留空则由 SenseVoice 自动识别。';
};
const translationSwitch=$('setting-translate_subtitles');
translationSwitch.parentElement.insertAdjacentHTML('afterend',[
  selectField('setting-target_language','翻译目标语言',[
    ['auto','自动互译（中文译英语，其他语言译简体中文）'],
    ...modelLanguages.map(([code,label])=>[code,code==='zh'?'简体中文':label])]),
  checkField('setting-skip_target_language','原声为目标语言时，跳过语音识别和翻译'),
  '<p class="muted" id="target-hint"></p>'
].join(''));
function updateTargetOptions(){
  const auto=$('setting-target_language').value==='auto';
  const skip=$('setting-skip_target_language');
  skip.disabled=auto||!translationSwitch.checked;
  $('target-hint').textContent=auto?'选择固定的目标语言后，可跳过同语种频道。'
    :'优先查看音轨语言，其次参考频道名称和原声语言设置。无法判断时仍会尝试识别。跳过时仅双语模式显示节目自带的文字字幕。';
}
$('setting-target_language').onchange=updateTargetOptions;
translationSwitch.onchange=updateTargetOptions;
function subtitleStyleFields(prefix,label,color){
  const id='setting-subtitle_'+prefix;
  return '<div class="subtitle-style-row"><label>'+label+'字体<input id="'+id+'font" list="subtitle-fonts" maxlength="100" placeholder="默认字体" autocomplete="off" spellcheck="false"></label>'+
    field(id+'size',label+'字号（12–72）','number',28)+field(id+'color',label+'颜色','color',color)+'</div>';
}
const form=$('settings-form'),appearance=$('settings-style');
appearance.innerHTML=[
 '<div class="style-text">',
 selectField('setting-subtitle_order','字幕显示',[['below','译文在原文下面'],['above','译文在原文上面'],['translation_only','只显示译文']]),
 '<p class="muted" id="translation-only-hint" hidden>只显示译文时，请开启并配置 AI 字幕翻译。等待翻译、跳过或翻译失败时，画面不显示字幕。</p>',
 '<datalist id="subtitle-fonts"><option value="Microsoft YaHei">微软雅黑</option><option value="SimSun">宋体</option><option value="SimHei">黑体</option><option value="KaiTi">楷体</option><option value="FangSong">仿宋</option><option value="DengXian">等线</option><option>Arial</option><option>Segoe UI</option><option>Times New Roman</option><option>Consolas</option></datalist>',
 subtitleStyleFields('original_','原文','#ffffff'),subtitleStyleFields('','译文','#74e4cf'),
 '<p class="muted">可选择字体或输入已安装的字体名称，留空使用默认字体。</p></div>',
 '<div class="style-position">',
 '<div class="settings-grid">',
 selectField('setting-subtitle_align','水平对齐',[['center','居中'],['left','居左'],['right','居右']]),selectField('setting-subtitle_position','显示位置',[['bottom','从底部向上'],['center','固定居中'],['top','从顶部向下']]),
 field('setting-subtitle_height','字幕中心线（画面 %）','number',20),field('setting-subtitle_width','字幕宽度（画面 %）','number',90),'</div>',
 field('setting-subtitle_margin','上下安全边距（0–240）','number',30),
 '<p class="muted">中心线和宽度可填 1–100。例如从底部向上 40%，字幕就显示在距底边 40% 的位置。</p></div>',
 '<div class="style-sample"><h3>效果预览</h3>',
 '<div class="subtitle-preview" aria-label="字幕位置预览"><div id="preview-region"><span id="preview-original">Hello, VVU3!</span><span id="preview-translation">你好，VVU3！</span></div></div>',
 '</div>'
].join('');
$('settings-playback').insertAdjacentHTML('beforeend',[
 '<h3>文字记录</h3>',
 checkField('setting-record_captions','自动保存字幕原文与译文到本地'),'<p class="muted">本地记录使用当前 Windows 用户加密保护。可在“文字记录”中查看和导出；导出的 TXT 是普通文本。</p>',
].join(''));
$('settings-general').insertAdjacentHTML('afterbegin',selectField('setting-theme','界面外观',[['dark','纯深色'],['glass','深色毛玻璃'],['light','浅色毛玻璃']]));
$('setting-ai_endpoint').parentElement.insertAdjacentHTML('beforebegin',selectField('setting-ai_provider','翻译服务',[['custom','自定义兼容服务'],['deepseek','DeepSeek'],['openai','OpenAI'],['siliconflow','硅基流动']]));
const asrTest=document.createElement('button');asrTest.type='button';asrTest.className='outline full';asrTest.id='asr-test';asrTest.textContent='测试语音识别连接';$('recognition-options').after(asrTest);const aiTest=document.createElement('button');aiTest.type='button';aiTest.className='outline full';aiTest.textContent='测试翻译连接';aiTest.id='translation-test';$('setting-ai_key').parentElement.after(aiTest);
for(const key of ['subtitle_height','subtitle_width'])Object.assign($('setting-'+key),{min:'1',max:'100',step:'1',required:true});
const styleFields=['font','original_font','size','original_size','color','original_color','align','position','order','height','width','margin'];
settingFields.push('target_language','skip_target_language','asr_mode','offline_model','language_action',
  ...styleFields.map(key=>'subtitle_'+key),'recording_dir','record_captions','theme','ai_provider');
const recordingDirectory=$('setting-recording_dir');
$('recording-browse').onclick=async function(){
  this.disabled=true;
  try{
    const path=await call('choose_recording_directory');
    if(path)recordingDirectory.value=path;
  }catch(e){
    $('settings-status').textContent=errorText(e);
    $('settings-status').scrollIntoView({block:'nearest'});
  }finally{this.disabled=false;}
};
$('recording-reset').onclick=()=>{recordingDirectory.value='';recordingDirectory.focus();};
function updateRecognitionOptions(){
  const mode=$('setting-asr_mode').value;
  const missing=!$('setting-asr_endpoint').value.trim()||!$('setting-asr_model').value.trim();
  $('whisper-connection').hidden=mode!=='online';
  $('offline-options').hidden=mode!=='offline';
  $('asr-hint').textContent=mode==='offline'
    ?'优先使用节目自带的文字字幕，无需语音模型。没有原生字幕时在本机流式识别，音频不上传。英语节目可填 en，中文填 zh；语言留空时只用默认模型。请先下载所选模型。DeepSeek 只负责文字翻译。'
    :missing?'还没有配置在线识别。可改用本机流式识别；原生字幕不需要识别服务。'
    :'仅在没有原生字幕轨时，将短音频发送到下面的 Whisper 兼容服务。翻译密钥不会用于识别。';
  asrTest.textContent=mode==='offline'?'测试本机流式识别':'测试语音识别连接';
}
$('setting-asr_mode').onchange=()=>{updateRecognitionOptions();asrTest.nextElementSibling.textContent='';};
for(const key of ['asr_endpoint','asr_model'])$('setting-'+key).oninput=updateRecognitionOptions;
const settingsNav=$('settings-nav');
function selectSettingsPanel(id){
  for(const button of settingsNav.children){
    const panel=$(button.getAttribute('aria-controls'));
    panel.hidden=panel.id!==id;
    button.setAttribute('aria-pressed',String(!panel.hidden));
  }
  $('settings-content').scrollTop=0;
}
for(const button of settingsNav.children)button.onclick=()=>selectSettingsPanel(button.getAttribute('aria-controls'));
form.addEventListener('invalid',e=>{
  const panel=e.target.closest('fieldset');
  if(panel?.hidden&&form.querySelector('input:invalid,select:invalid')?.closest('fieldset')===panel)selectSettingsPanel(panel.id);
},true);
$('view-subtitles').onclick=()=>attempt(()=>openSettings(false,true));
async function openSettings(focusSpeech=false,styleOnly=false){
  settingsView=await call('get_settings');
  populateSettings(settingsView);
  settingsNav.hidden=styleOnly;
  for(const panel of form.querySelectorAll('fieldset'))panel.disabled=styleOnly&&panel!==appearance;
  setText('settings-title',styleOnly?'字幕外观':'播放与字幕设置');
  selectSettingsPanel(styleOnly?'settings-style':focusSpeech?'settings-speech':'settings-playback');
  updateSubtitlePreview();
  showDialog('settings-dialog');
  $('settings-content').scrollTop=0;
  if(styleOnly)return;
  recordingDirectory.placeholder=settingsView.default_recording_dir||'使用默认录像目录';
  recordingDirectory.title='默认录像目录 '+recordingDirectory.placeholder;
  $('news-help').textContent='';
  for(const [lang] of modelLanguages)$('model-'+lang).value=settingsView.language_models?.[lang]||'';
  for(const b of [asrTest,aiTest])b.nextElementSibling.textContent='';
  applyTheme();updateRecognitionOptions();updateTargetOptions();
  if(focusSpeech){
    $('setting-asr_mode').focus({preventScroll:true});
    $('setting-asr_mode').scrollIntoView({block:'center'});
  }
  $('models-feedback').textContent='';
  await refreshModels();
}
function collectSettings(){const settings={};for(const key of settingFields){const e=$('setting-'+key);settings[key]=e.type==='checkbox'?e.checked:e.type==='number'?Number(e.value):e.value.trim();}settings.language_models={};for(const [lang] of modelLanguages){const v=$('model-'+lang).value;if(v)settings.language_models[lang]=v;}return settings;}
function applyTheme(){document.body.dataset.theme=settingsView?.theme||'dark';}
function updateSubtitlePreview(){
  const value=key=>$('setting-subtitle_'+key).value;
  const percent=key=>Math.min(100,Math.max(1,Number(value(key))||1));
  const w=percent('width'),h=percent('height'),align=value('align'),position=value('position');
  const a=$('preview-original'),b=$('preview-translation'),region=$('preview-region');
  a.hidden=value('order')==='translation_only';b.style.order=value('order')==='above'?-1:1;
  $('translation-only-hint').hidden=!a.hidden;
  function styleLine(el,prefix){
    const font=value(prefix+'font').trim();
    const size=Math.min((Number(value(prefix+'size'))||28)/7.2,w/4);
    Object.assign(el.style,{color:value(prefix+'color'),fontSize:size+'cqh',fontFamily:font?CSS.escape(font):''});
    return el.hidden?0:size;
  }
  const line=position==='top'?h:position==='center'?50:100-h;
  const half=(styleLine(a,'original_')+styleLine(b,''))*1.1/2;
  const edge=Math.min(50,half+Math.max(3,Number(value('margin'))||0)/7.2);
  const y=Math.max(edge,Math.min(100-edge,line));
  $('setting-subtitle_height').disabled=position==='center';
  Object.assign(region.style,{
    width:w+'%',height:(2*half)+'%',left:({left:0,center:(100-w)/2,right:100-w}[align]||0)+'%',
    top:(y-half)+'%',textAlign:align,justifyContent:'center'
  });
}
for(const key of styleFields)$('setting-subtitle_'+key).oninput=updateSubtitlePreview;
$('setting-ai_provider').onchange=()=>{const p=$('setting-ai_provider').value;const v={deepseek:['https://api.deepseek.com/chat/completions','deepseek-flash'],openai:['https://api.openai.com/v1/chat/completions','gpt-4.1-mini'],siliconflow:['https://api.siliconflow.cn/v1/chat/completions','deepseek-ai/DeepSeek-V3']}[p];if(v){$('setting-ai_endpoint').value=v[0];$('setting-ai_model').value=v[1];}$('setting-ai_key').value='';$('settings-status').textContent='已填入服务地址和模型示例。请填写对应服务的密钥；模型名可按账号可用列表修改。';};
form.onsubmit=async e=>{
  e.preventDefault();
  const b=$('settings-save');if(b.disabled)return;
  b.disabled=true;$('settings-status').textContent='正在保存…';
  try{
    const styleOnly=settingsNav.hidden;
    // A language switch or journal toggle may have occurred while the
    // fullscreen editor was open. Merge only the appearance fields.
    const settings=styleOnly?await call('get_settings'):collectSettings();
    if(styleOnly)for(const key of styleFields){
      const field=$('setting-subtitle_'+key);
      settings['subtitle_'+key]=field.type==='number'?Number(field.value):field.value.trim();
    }
    const logosChanged=!styleOnly&&settings.logo_template!==settingsView?.logo_template;
    await call('save_settings',{settings});
    // Only the save itself gates dismissal. No re-reading models or rebuilding
    // the channel list when changing subtitle appearance or speech settings.
    for(const key of ['asr_key','ai_key']){settings[key]='';$('setting-'+key).value='';}
    settingsView=settings;applyTheme();
    const model=settings.language_models[settings.asr_language]||settings.offline_model;
    const needsModel=settings.asr_mode==='offline'&&!modelEntries.some(m=>m.id===model&&m.ready);
    const needsService=settings.asr_mode==='online'&&(!settings.asr_endpoint||!settings.asr_model);
    const needsTranslation=settings.subtitle_order==='translation_only'&&(!settings.translate_subtitles||!settings.ai_endpoint||!settings.ai_model);
    const notice=styleOnly?'字幕外观已保存'
      :needsTranslation?'设置已保存。只显示译文时，请开启并配置 AI 字幕翻译。'
      :needsModel?'设置已保存。原生字幕可直接使用；语音识别需要下载所选本机模型。'
      :needsService?'设置已保存。原生字幕可直接使用；语音识别需要配置识别服务。':'设置已保存';
    $('settings-status').textContent=notice;closeDialog('settings-dialog');message(notice);
    if(lastStatus?.captions?.enabled)void poll(true);
    if(logosChanged){clearLogoImages();void attempt(loadCatalog);}
  }catch(e){
    $('settings-status').textContent=errorText(e);
    $('settings-status').scrollIntoView({block:'nearest'});
  }finally{b.disabled=false;}
};
for(const [b,kind] of [[asrTest,'recognition'],[aiTest,'translation']]){
  const feedback=document.createElement('p');feedback.className='feedback';feedback.setAttribute('role','status');b.after(feedback);
  b.onclick=()=>attempt(async()=>{
    b.disabled=true;feedback.textContent='正在测试，请稍候…';
    const settings=collectSettings();
    try{
      const result=await call('test_service',{kind,settings});
      if(kind==='recognition'&&settings.asr_mode!==$('setting-asr_mode').value)return;
      feedback.textContent=result+(kind==='translation'?'\n本次只测试了文字翻译，未测试语音识别。':'');
    }catch(e){feedback.textContent=errorText(e);}finally{b.disabled=false;}
  });
}
let modelEntries=[],modelRefresh=0;
const removeModelDialog=dialog('model-remove-dialog','删除离线模型？',
  '<p id="model-remove-detail"></p><p class="muted">只删除本机模型文件，不更改语言设置。再次使用时需要重新下载。</p>'+
  '<div class="model-actions"><button type="button" id="model-keep" class="outline" autofocus>取消</button>'+
  '<button type="button" id="model-delete" class="outline model-delete">确认删除</button></div>');
$('model-keep').onclick=()=>closeDialog(removeModelDialog.id);
function modelSize(bytes){return bytes<1e6?Math.ceil(bytes/1000)+' KB':Math.round(bytes/1e6)+' MB';}
function confirmModelRemoval(m){
  const selection=collectSettings();
  const selected=selection.offline_model===m.id||Object.values(selection.language_models).includes(m.id);
  $('model-remove-detail').textContent=`${m.id} 占用约 ${modelSize(m.storedBytes)}。`+(selected?'当前设置已选用这个模型。':'');
  $('model-delete').onclick=()=>attempt(async()=>{
    closeDialog(removeModelDialog.id);
    const feedback=$('models-feedback');
    try{
      const freed=await call('delete_model',{id:m.id});
      feedback.textContent=`已删除 ${m.id}，移除约 ${modelSize(freed)} 的本地文件。`;
    }catch(e){feedback.textContent=errorText(e);}
    await refreshModels();
  });
  showDialog(removeModelDialog.id);
}
async function refreshModels(){
  const request=++modelRefresh,entries=await call('model_status');
  if(request!==modelRefresh)return modelEntries;
  modelEntries=entries;
  const list=$('models-status');list.replaceChildren();
  for(const m of entries){
    const row=document.createElement('div'),text=document.createElement('span'),actions=document.createElement('div');
    row.className='model-row';row.dataset.model=m.id;actions.className='model-actions';
    const p=m.progress;
    const status=m.ready?'已下载 · '+modelSize(m.storedBytes):m.downloading&&p?
      p.status+' '+Math.round(100*p.received/(p.total||1))+'%':
      (p&&p.status!=='已就绪'?p.status:m.storedBytes?'未完整下载 · '+modelSize(m.storedBytes):modelSize(m.bytes));
    text.textContent=m.id+' · '+status;
    function button(label,action,danger=false){
      const b=document.createElement('button');b.type='button';b.className=danger?'outline model-delete':'outline';
      b.textContent=label;b.setAttribute('aria-label',label+' '+m.id);b.onclick=action;actions.append(b);
    }
    if(!m.ready||m.downloading)button(m.downloading?'取消':'下载',()=>attempt(async()=>{
      $('models-feedback').textContent='';
      await call(m.downloading?'cancel_download':'download_model',{id:m.id});await refreshModels();
    }));
    if(!m.downloading&&(m.ready||m.storedBytes))button('删除',()=>confirmModelRemoval(m),true);
    row.append(text,actions);list.append(row);
  }
  return entries;
}
$('record-toggle').onchange=()=>attempt(async()=>{const s=await call('get_settings');s.record_captions=$('record-toggle').checked;await call('save_settings',{settings:s});settingsView=s;message(s.record_captions?'本地文字记录已开启':'本地文字记录已关闭');});
dialog('journal-dialog','本地双语文字记录','<div class="guide-toolbar"><input id="journal-search" placeholder="搜索频道或文字"><button id="journal-refresh" class="outline">刷新</button><button id="journal-export" class="primary">导出 TXT</button></div><p class="muted">只保存开启记录后生成的文字，不录制音视频。显示最近 30 个记录日，最多 5000 条。</p><div id="journal-rows"></div>',true);
let journalRows=[];function drawJournal(){const q=$('journal-search').value.toLowerCase(),frag=document.createDocumentFragment();for(const r of journalRows.filter(r=>[r.channel,r.original,r.translation].join(' ').toLowerCase().includes(q)).slice(0,1000)){const article=document.createElement('article');article.className='journal-row';const h=document.createElement('small');h.textContent=new Date(r.timestamp*1000).toLocaleString()+' · '+r.channel;const a=document.createElement('p'),b=document.createElement('p');a.textContent=r.original;b.textContent=r.translation;b.className='translation';article.append(h,a,b);frag.append(article);}$('journal-rows').replaceChildren(frag);if(!frag.childNodes.length&&!$('journal-rows').children.length)$('journal-rows').textContent='还没有记录。先开启“记录”，然后开启实时字幕。';}
async function refreshJournal(){journalRows=await call('get_journal');drawJournal();}$('journal-open').onclick=()=>attempt(async()=>{showDialog('journal-dialog');await refreshJournal();});$('journal-search').oninput=drawJournal;$('journal-refresh').onclick=()=>attempt(refreshJournal);$('journal-export').onclick=()=>attempt(async()=>{const path=await call('export_journal');if(path)message('文字已导出到 '+path);});
let lastNotice=0,noticeTimer=null,noticeLanguage='';
function updateLanguageNotice(v){if(!v?.suggested_language||!v.notice||lastNotice===v.notice||settingsView?.language_action==='off')return;lastNotice=v.notice;noticeLanguage=v.suggested_language;const names={en:'英语',ja:'日语',de:'德语',zh:'中文',fr:'法语',es:'西班牙语',ko:'韩语'};$('language-message').textContent='检测到'+(names[noticeLanguage]||noticeLanguage)+'，与设定语言不一致';$('language-notice').hidden=false;clearInterval(noticeTimer);let seconds=5;const mode=settingsView?.language_action||'prompt';$('language-countdown').textContent=mode==='auto'?'5 秒后切换':mode==='dismiss'?'5 秒后关闭':'';if(mode==='auto'||mode==='dismiss')noticeTimer=setInterval(()=>{seconds--;$('language-countdown').textContent=seconds+' 秒后'+(mode==='auto'?'切换':'关闭');if(seconds<=0){clearInterval(noticeTimer);if(mode==='auto')$('language-switch').click();else $('language-notice').hidden=true;}},1000);}
$('language-dismiss').onclick=()=>{clearInterval(noticeTimer);$('language-notice').hidden=true;};$('language-switch').onclick=()=>attempt(async()=>{clearInterval(noticeTimer);try{await call('switch_language',{language:noticeLanguage});settingsView=await call('get_settings');subtitleWanted=true;$('language-notice').hidden=true;await poll();}catch(e){$('language-countdown').textContent=errorText(e);}});
document.addEventListener('DOMContentLoaded',()=>{
  syncWindow();void attempt(loadSources);
  void attempt(async()=>{settingsView=await call('get_settings');applyTheme();});
});
setInterval(()=>{
  if(extraPanes.length)void attempt(refreshMulti);
  if($('settings-dialog').open&&!settingsNav.hidden&&modelEntries.some(m=>m.downloading))void attempt(refreshModels);
},2500);

const sourcePicker=document.querySelector('.source-picker');document.querySelector('.top-actions').prepend(sourcePicker);

const headerJournal=document.createElement('button');headerJournal.className='tab';headerJournal.textContent='字幕记录';headerJournal.onclick=()=>$('journal-open').click();document.querySelector('.topbar nav').append(headerJournal);
