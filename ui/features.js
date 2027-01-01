'use strict';
const logoImages=new Map(),logoPending=new Set(),logoQueue=[];let logoJobs=0,logoEpoch=0;
function attachLogo(avatar,c){
  if(!c.logo)return;
  const draw=value=>{if(!value)return;const img=document.createElement('img');img.alt=c.name+' 台标';img.decoding='async';img.src=value;img.onerror=()=>{avatar.textContent=Array.from(c.name)[0]||'TV';};avatar.replaceChildren(img);};
  if(logoImages.has(c.id)){draw(logoImages.get(c.id));return;}
  if(!logoPending.has(c.id)){logoPending.add(c.id);logoQueue.push(c.id);pumpLogos();}
}
function pumpLogos(){
  if(document.body?.classList.contains('booting'))return;
  while(logoJobs<3&&logoQueue.length){
    const id=logoQueue.shift(),epoch=logoEpoch;logoJobs++;
    call('channel_logo',{id}).catch(()=>'').then(value=>{
      if(epoch!==logoEpoch)return;
      if(logoImages.size>256)logoImages.clear();
      logoImages.set(id,value);logoPending.delete(id);
      const row=[...$('channel-rows').children].find(el=>el.dataset.channelId===id);
      const channel=channelIndex.get(id);
      if(value&&row&&channel)attachLogo(row.querySelector('.channel-avatar'),channel);
    }).finally(()=>{logoJobs--;pumpLogos();});
  }
}
function clearLogoImages(){++logoEpoch;logoImages.clear();logoPending.clear();logoQueue.length=0;}
let subtitleWanted=false,captionStarting=false,captionAutomatic=false;
let captionGeneration,captionRevision,captionDefault=false,captionSuppressed=false,captionFailure='';
// An explicit stop lasts through seeks and preference saves, but not a new tune.
// Retry a failed automatic start only on a new tune, settings change or model install.
function syncCaptionPreference(data,enabled){
  if(captionStarting||!data.session||typeof data.autoCaptions!=='boolean')return;
  const changed=captionGeneration!==data.session.generation;
  const activated=data.autoCaptions&&!captionDefault;
  if(changed||activated)captionSuppressed=false;
  if(changed||captionDefault!==data.autoCaptions||captionRevision!==data.captionRevision)captionFailure='';
  captionGeneration=data.session.generation;captionRevision=data.captionRevision;captionDefault=data.autoCaptions;
  if(data.profileSubtitles===false||(!captionDefault&&captionAutomatic)){
    subtitleWanted=false;captionAutomatic=false;
    if(enabled)void attempt(()=>setCaptions(false,true,data.session));
    return;
  }
  if(data.playback?.phase!=='playing'||data.playback.ended||enabled||captionFailure||captionSuppressed)return;
  if(subtitleWanted||captionDefault)void attempt(()=>setCaptions(true,!subtitleWanted||captionAutomatic,data.session));
}
function updateCaptions(data){
  const v=data.captions||{},enabled=!!v.enabled;
  syncCaptionPreference(data,enabled);
  const on=enabled||subtitleWanted;
  setText('captions-toggle',on?'关闭实时字幕':'开启实时字幕');
  $('captions-toggle').setAttribute('aria-pressed',String(on));
  const source={skipped:'同语种跳过',native:'原生字幕',offline:'本机流式识别',online:'在线语音识别'}[v.source]||'';
  setText('caption-source',source);$('caption-source').hidden=!enabled||!source;
  const summary=$('caption-summary');
  setText('caption-summary',captionFailure|| (v.translation_error?'翻译失败：'+v.translation_error:v.status==='实时字幕已更新'||v.status==='已显示原文，正在翻译…'?(v.translation||v.original||'等待语音…'):(v.status||'原生字幕优先 · 无字幕时识别语音')));
  if(enabled&&data.playback?.recording&&['offline','online'].includes(v.source)){
    setText('caption-summary','录制期间暂停语音识别，停止录制后自动恢复');
  }
  summary.title=[source,v.status].filter(Boolean).join(' · ');
  setText('caption-detail',[source,v.original,v.translation,v.status,v.translation_error].filter(Boolean).join('\n'));
}
async function setCaptions(enabled,automatic=false,expected=lastStatus?.session){
  if(captionStarting)return;
  captionStarting=true;subtitleWanted=enabled;captionAutomatic=automatic&&enabled;
  if(!automatic)captionSuppressed=!enabled;
  captionFailure='';
  const button=$('captions-toggle');button.disabled=true;
  try{
    await call('captions_enable',{enabled,expected});
  }catch(e){
    subtitleWanted=false;
    if(automatic){captionFailure=errorText(e);return;}
    if(enabled&&/尚未配置语音识别|离线模型尚未就绪/.test(errorText(e)))await openSettings(true);
    message(errorText(e));$('caption-summary').textContent=errorText(e);
  }finally{
    await poll(true);
    captionStarting=false;button.disabled=false;
  }
}
$('captions-toggle').onclick=()=>attempt(async()=>{
  if(captionStarting)return;
  const enable=!(subtitleWanted||lastStatus?.captions?.enabled);
  if(enable&&!activePlayback)throw new Error('请先播放频道或本地媒体');
  if(enable&&lastStatus?.profileSubtitles===false)throw new Error('当前直播源未允许字幕，请先在来源配置中开启');
  await setCaptions(enable);
});
const settingFields=['epg_url','epg_timezone_minutes','replay_shift_minutes','logo_template','asr_endpoint','asr_model','asr_key','asr_language','ai_endpoint','ai_model','ai_key','translate_subtitles'];
function populateSettings(settings){
  for(const key of settingFields){const e=$('setting-'+key);if(e.type==='checkbox')e.checked=settings[key];else e.value=settings[key]??'';}
  for(const prefix of ['asr','ai'])$('setting-'+prefix+'_key').placeholder=settings[prefix+'_key_set']?'已保存；留空不更改':'未保存密钥';
  $('settings-status').textContent='';
}
$('settings-open').onclick=()=>attempt(openSettings);
$('ai-settings').onclick=()=>attempt(async()=>{closeDialog('ai-dialog');await openSettings(true);});
$('guide-settings').onclick=()=>attempt(openSettings);
function dateKey(seconds){const d=new Date(seconds*1000);return `${d.getFullYear()}-${String(d.getMonth()+1).padStart(2,'0')}-${String(d.getDate()).padStart(2,'0')}`;}
function guideTime(seconds){const d=new Date(seconds*1000);return [d.getHours(),d.getMinutes()].map(v=>String(v).padStart(2,'0')).join(':');}
function recentDates(now,days){
  const dates=[],date=new Date(now*1000);
  // Seven rolling days include a partial day at each end of the interval.
  for(let i=0;i<=Math.min(days,7);i++){
    dates.push(dateKey(date.getTime()/1000));
    date.setDate(date.getDate()-1);
  }
  return dates;
}
function manualInterval(day,time,minutes,now,days){
  const start=new Date(`${day}T${time}:00`).getTime()/1000;
  if(!Number.isFinite(start)||dateKey(start)!==day||guideTime(start)!==time)throw new Error('请选择有效的日期和开始时间');
  if(!Number.isInteger(minutes)||minutes<1||minutes>360)throw new Error('时长应在 1 分钟至 6 小时之间');
  if(start>=now)throw new Error('请选择已经播出的时间');
  const earliest=Math.ceil((now-days*86400)/60)*60;
  if(start<earliest)throw new Error(`超出 ${days} 天回看范围，最早可选 ${dateKey(earliest)} ${guideTime(earliest)}`);
  return {start,end:Math.min(now,start+minutes*60),manual:true,title:`${time} 时段回看`};
}
let guideRequest=0,guideBusy=false,guideChoices=null,sourceEpoch=0;
let guideDeadline=Infinity,guideToday='',refreshingSchedule=false;
function resetGuideSource(){
  ++sourceEpoch;++guideRequest;guideChoices=null;guideBusy=false;
  guideDeadline=Infinity;guideToday='';
  $('guide-channel').replaceChildren();$('guide-channel').value='';
  $('guide-days').replaceChildren();$('guide-rows').replaceChildren();
  $('guide-status').textContent='请选择当前来源的频道';
  $('replay-controls').hidden=true;$('replay-start').onclick=null;
  $('replay-tvod-option').hidden=true;$('replay-duration').value='60';
  for(const id of ['guide-date','replay-time']){$(id).min='';$(id).max='';}
  resetGuideTime(null);
}
function showGuide(visible){
  const button=$('guide-open');
  button.classList.toggle('active',visible);
  button.setAttribute('aria-pressed',String(visible));
  button.setAttribute('aria-expanded',String(visible));
  if($('guide-panel').hidden===!visible)return;
  $('guide-panel').hidden=!visible;
  if(!visible)++guideRequest;
  refreshViewport();
}
function selectGuideChannel(selected){
  const select=$('guide-channel');
  if(guideChoices!==channels){
    const frag=document.createDocumentFragment();
    const empty=document.createElement('option');
    empty.value='';empty.textContent='请选择频道';frag.append(empty);
    for(const c of channels){const o=document.createElement('option');o.value=c.id;o.textContent=c.name;frag.append(o);}
    select.replaceChildren(frag);guideChoices=channels;
  }
  select.value=channels.some(c=>c.id===selected)?selected:'';
}
function resetGuideTime(selected,live=false){
  const last=!live&&current===selected&&activeReplay?.id===selected?activeReplay:null;
  const now=Math.floor(Date.now()/1000);
  $('guide-date').value=dateKey(last?.start??now);
  $('replay-time').value=guideTime(last?.start??Math.max(now-3600,new Date().setHours(0,0,0,0)/1000));
  $('replay-tvod').checked=!!last?.tvod;
}
async function syncGuideCatalog(background=false){
  const previous=$('guide-channel').value;
  const selected=channels.some(c=>c.id===previous)?previous:current;
  selectGuideChannel(selected);
  if(previous!==$('guide-channel').value||!$('guide-date').value)resetGuideTime(selected);
  if(!$('guide-panel').hidden)await renderGuide(background&&previous===selected);
}
async function openGuide(selected=current,live=false){
  showGuide(true);
  await followGuide(selected,live);
}
async function followGuide(selected,live){
  if($('guide-panel').hidden)return;
  const previous=$('guide-channel').value;
  selectGuideChannel(selected);
  if(live||previous!==$('guide-channel').value||!$('guide-date').value)resetGuideTime(selected,live);
  await renderGuide();
}
async function startFromGuide(id,result,readInterval){
  if(guideBusy)return;
  const epoch=sourceEpoch;guideBusy=true;
  try{
    const p=readInterval(),channel=channels.find(c=>c.id===id);
    const route=current===id?Number($('route').value||0):0;
    const replay=p.live?null:{start:p.start,end:p.end,title:p.title,manual:!!p.manual,canUseTvod:result.canUseTvod,tvod:!!result.canUseTvod&&$('replay-tvod').checked};
    await play(channel,route,replay);
  }catch(e){if(epoch===sourceEpoch)$('guide-status').textContent=errorText(e);}
  finally{if(epoch===sourceEpoch)guideBusy=false;}
}
const guideClock=new Intl.DateTimeFormat('zh-CN',{hour:'2-digit',minute:'2-digit',hour12:false});
async function renderGuide(background=false){
  const serial=++guideRequest,id=$('guide-channel').value,day=$('guide-date').value;
  guideDeadline=Infinity;
  if(!background||!id){
    $('guide-rows').replaceChildren();$('guide-days').replaceChildren();$('replay-controls').hidden=true;$('replay-start').onclick=null;
  }
  if(!id){$('guide-status').textContent=channels.length?'从左侧选台，即可查看节目单与回看。':'导入频道后，在这里查看节目单与回看。';return;}
  if(!background)$('guide-status').textContent='正在读取节目单…';
  let result;
  // Use adjacent local midnights rather than assuming a day is always 24 hours.
  const from=new Date(`${day}T00:00:00`),to=new Date(from);to.setDate(to.getDate()+1);
  if(!Number.isFinite(from.getTime())){$('guide-status').textContent='请选择有效的节目日期';return;}
  try{result=await call('get_guide',{id,dayStart:from.getTime()/1000,dayEnd:to.getTime()/1000});if(!result)throw new Error('暂时无法读取节目单');}catch(e){if(serial===guideRequest)$('guide-status').textContent=errorText(e);return;}
  if(serial!==guideRequest)return;
  const rows=result.programmes.filter(p=>p.end>from.getTime()/1000&&p.start<to.getTime()/1000),days=result.replayDays||0;
  guideToday=dateKey(result.now);
  const lastDay=new Date(result.now*1000);lastDay.setDate(lastDay.getDate()+7);
  $('guide-date').max=dateKey(lastDay.getTime()/1000);
  $('guide-days').replaceChildren();$('replay-controls').hidden=true;$('replay-start').onclick=null;
  for(const p of rows){
    if(p.start>result.now)guideDeadline=Math.min(guideDeadline,p.start);
    if(p.live)guideDeadline=Math.min(guideDeadline,p.end);
    if(p.replay)guideDeadline=Math.min(guideDeadline,p.start+days*86400+1);
  }
  if(days){
    const earliest=Math.ceil((result.now-days*86400)/60)*60;
    $('guide-date').min=dateKey(result.now-days*86400);
    $('replay-time').min=dateKey(earliest)===day?guideTime(earliest):'';
    $('replay-time').max=dateKey(result.now)===day?guideTime(result.now):'';
    recentDates(result.now,days).forEach((value,index)=>{
      const button=document.createElement('button');
      button.textContent=['今天','昨天','前天'][index]||value.slice(5).replace('-','/');
      button.title=value;button.setAttribute('aria-pressed',String(value===day));
      button.onclick=()=>{ $('guide-date').value=value;return attempt(renderGuide); };
      $('guide-days').append(button);
    });
    $('replay-controls').hidden=day>guideToday;
    $('replay-tvod-option').hidden=!result.canUseTvod;
    $('replay-start').onclick=()=>startFromGuide(id,result,()=>manualInterval(day,$('replay-time').value,Number($('replay-duration').value),Math.floor(Date.now()/1000),days));
  }else{
    $('guide-date').min='';
  }
  const rule=days?`${days} 天回看${result.automatic?' · 自动识别 playseek':''}`:'此频道未提供可识别的回看规则';
  $('guide-status').textContent=`${rule} · ${result.matched||/正在加载|失败/.test(result.status)?result.status:'未匹配到节目单，请检查频道名称或更新节目单'}`;
  const frag=document.createDocumentFragment();
  for(const p of rows){const row=document.createElement('article');row.className='programme'+(p.live?' current':'');
    const clock=document.createElement('time');clock.textContent=[p.start,p.end].map(t=>guideClock.format(new Date(t*1000))).join('–');
    const copy=document.createElement('div'),title=document.createElement('strong'),desc=document.createElement('p');title.textContent=p.title;desc.textContent=p.description;copy.append(title,desc);
    const button=document.createElement('button');
    if(p.start>result.now){
      bindReservation(button,result.source,id,p.start);
    }else{
      button.textContent=p.live?'正在直播':p.replay?'观看回看':days&&p.start<result.now-days*86400?'已过期':'无可用回看';
      button.disabled=!p.live&&!p.replay;button.className=p.replay?'primary':'outline';
      button.onclick=()=>startFromGuide(id,result,()=>p);
    }
    row.append(clock,copy,button);frag.append(row);
  }
  if(!rows.length){
    const empty=document.createElement('p');empty.className='muted';
    empty.textContent=day>guideToday?'这一天暂时没有节目预告，可更换日期或更新节目单。':
      days?'这一天没有节目单。仍可在上方选定开始时间和时长，按时间回看。':'这一天没有节目。可更换日期，或在设置中填写节目单地址后更新。';
    frag.append(empty);
  }
  const scroll=$('guide-rows').scrollTop;
  $('guide-rows').replaceChildren(frag);
  if(background){$('guide-rows').scrollTop=scroll;return;}
  $('guide-rows').scrollTop=0;
  const live=$('guide-rows').querySelector('.current');
  if(live){
    const list=$('guide-rows');
    list.scrollTop=live.offsetTop-list.offsetTop-Math.min(100,list.clientHeight/3);
  }
}
// Follow both clocks: the playing channel and the browsed guide may differ.
async function refreshSchedule(now){
  if(refreshingSchedule)return;
  const [start,end]=channelIndex.get(current)?.slot||[];
  const changed=activePlayback&&!activeReplay&&now>=(catalogClock<start?start:end);
  const visible=!$('guide-panel').hidden&&$('guide-channel').value;
  const midnight=visible&&guideToday&&guideToday!==dateKey(now);
  if(!changed&&!(visible&&now>=guideDeadline)&&!midnight)return;
  refreshingSchedule=true;
  try{
    if(midnight&&$('guide-date').value===guideToday)resetGuideTime($('guide-channel').value,true);
    if(changed)await loadCatalog(true);
    else await renderGuide(!midnight);
  }finally{refreshingSchedule=false;}
}
$('guide-open').onclick=()=>{if($('guide-panel').hidden)return attempt(()=>openGuide(current||$('guide-channel').value));showGuide(false);};
$('guide-close').onclick=()=>showGuide(false);
$('guide-channel').onchange=()=>{resetGuideTime($('guide-channel').value);return attempt(renderGuide);};
$('guide-date').onchange=()=>attempt(renderGuide);
for(const [id,command] of [['guide-refresh','refresh_guide'],['guide-import','import_guide_file']]){
  $(id).onclick=()=>attempt(async()=>{
    const b=$(id),epoch=sourceEpoch;
    b.disabled=true;$('guide-status').textContent='正在加载节目单，请稍候…';
    try{
      const count=await call(command);
      if(epoch!==sourceEpoch)return;
      if(count===null){await renderGuide();return;}
      clearLogoImages();await loadCatalog();
    }catch(e){if(epoch===sourceEpoch)$('guide-status').textContent=errorText(e);}
    finally{b.disabled=false;}
  });
}
$('return-live').onclick=()=>attempt(()=>retune(activeReplay?.route??0));
