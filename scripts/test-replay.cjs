'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');

// Run the actual guide and tuning handlers without a webview or any network access.
function rig(options={}){
  const calls=[],elements=new Map();
  const element=()=>({children:[],dataset:{},value:'',scrollTop:0,clientHeight:0,
    classList:{toggle(name,on){this[name]=on;}},
    append(...nodes){this.children.push(...nodes);},
    replaceChildren(...nodes){this.children=nodes;},
    setAttribute(key,value){this[key]=value;},querySelector(){return null;},showModal(){this.open=true;},close(){this.open=false;}
  });
  const get=id=>{if(!elements.has(id))elements.set(id,element());return elements.get(id);};
  const now=Math.floor(Date.now()/1000);
  const result={now,source:'qa',matched:true,status:'已加载',replayDays:7,canUseTvod:true,automatic:true,programmes:[]};
  let bookings=[];
  const invoke=async(command,args)=>{
    calls.push({command,...args});
    if(command==='get_guide')return result;
    if(command==='programme_reservations'){
      const c=args.change;
      if(c){
        bookings=bookings.filter(r=>!(c.id===r.id&&c.source===r.source&&c.start===r.start));
        if(!c.cancel)bookings.push({...c,channel:'QA',title:'未来',end:c.start+3600});
      }
      return bookings;
    }
    if(command==='tune'&&options.rejectTune)throw new Error('not available');
    if(command==='status')return {playback:options.playback||{phase:'playing'},session:{generation:100,epoch:0}};
    return {generation:calls.length,epoch:0};
  };
  const ctx=vm.createContext({window:{__TAURI__:{core:{invoke}},addEventListener(){}},
    document:{querySelector:()=>null,getElementById:get,createElement:element,createDocumentFragment:element,querySelectorAll:selector=>selector==='#guide-rows .reserve'?get('guide-rows').children[0]?.children.flatMap(r=>r.children.filter(b=>b.className==='reserve'))||[]:[],addEventListener(){}},
    ResizeObserver:class{observe(){}},performance,setInterval(){},setTimeout(){},clearTimeout(){},loadingOverlay:{cancel(){}}
  });
  for(const file of ['app.js','features.js','reservations.js'])vm.runInContext(fs.readFileSync(path.join(__dirname,'../ui',file),'utf8'),ctx);
  vm.runInContext("channels=[{id:'test',name:'测试频道',group:'新闻',now:'直播节目',routes:2}];current='test';channelIndex.set(current,channels[0]);catalogSource='qa';let sourceSaving=false;",ctx);
  get('programme-notices').hidden=true;
  get('route').value='1';
  return {ctx,get,calls,result};
}

test('the rolling seven-day window includes the partial first date and spans year boundaries',()=>{
  const {ctx}=rig();
  const now=new Date(2027,0,2,10,30).getTime()/1000;
  const dates=ctx.recentDates(now,7);
  assert.equal(dates.length,8);
  assert.equal(dates.at(-1),'2026-12-26');
  assert.equal(ctx.manualInterval(dates.at(-1),'10:30',60,now,7).start,now-7*86400);
  assert.throws(()=>ctx.manualInterval(dates.at(-1),'10:29',60,now,7),/超出/);
  assert.throws(()=>ctx.manualInterval(dates[0],'10:30',60,now,7),/已经播出/);
  assert.throws(()=>ctx.manualInterval(dates[0],'',60,now,7),/有效/);
  assert.equal(ctx.manualInterval(dates[0],'10:00',60,now,7).end,now);
});

test('a historical row plays the selected programme, stays labelled, then restores the live route',async()=>{
  const {ctx,get,calls,result}=rig();
  const start=result.now-86400,end=start+1800;
  result.programmes=[{start,end,title:'昨天的节目',replay:true}];
  await ctx.openGuide();
  assert.equal(get('guide-days').children.length,8);
  await get('guide-days').children[1].onclick();
  const row=get('guide-rows').children[0].children[0];
  await row.children[2].onclick();
  assert.deepEqual(calls.at(-1),{command:'replay',sourceId:'qa',id:'test',start,end,preferred:1,manual:false,tvod:false});
  assert.equal(get('return-live').hidden,false);
  await ctx.readStatus();
  assert.equal(get('info-title').textContent,'昨天的节目');
  await get('return-live').onclick();
  assert.deepEqual(calls.at(-2),{command:'tune',sourceId:'qa',id:'test',route:1,resumeArchive:false});
  assert.equal(calls.at(-1).command,'get_guide');
  assert.equal(get('guide-date').value,ctx.dateKey(result.now));
  assert.equal(get('return-live').hidden,true);
});

test('missing guide supports manual playback; future input stays in the side panel',async()=>{
  const {ctx,get,calls,result}=rig();
  result.matched=false;
  await ctx.openGuide();
  assert.equal(get('replay-controls').hidden,false);
  get('guide-date').value=ctx.dateKey(result.now+86400);
  get('replay-duration').value='60';get('replay-time').value='20:15';
  await ctx.renderGuide();await get('replay-start').onclick();
  assert.match(get('guide-status').textContent,/已经播出/);
  assert.equal(get('guide-panel').hidden,false);
  assert.equal(calls.filter(v=>v.command==='replay').length,0);
  await get('guide-days').children[1].onclick();
  get('replay-tvod').checked=true;
  await get('replay-start').onclick();
  const request=calls.at(-1);
  assert.equal(request.command,'replay');assert.equal(request.manual,true);assert.equal(request.tvod,true);
  assert.equal(request.end-request.start,3600);
  assert.equal(ctx.guideTime(request.start),'20:15');
});

test('guide toggle and close button stay in sync, tuning never reopens a collapsed guide',async()=>{
  const {ctx,get,calls}=rig();
  const button=get('guide-open');
  function selected(on){
    assert.equal(get('guide-panel').hidden,!on);
    assert.equal(button.classList.active,on);
    assert.equal(button['aria-pressed'],String(on));
    assert.equal(button['aria-expanded'],String(on));
  }
  await ctx.openGuide();
  selected(true);
  get('guide-close').onclick();
  selected(false);
  await vm.runInContext("channels.push({id:'second',name:'第二台',group:'新闻',routes:1});play(channels[1]);",ctx);
  selected(false);
  assert.ok(!calls.some(call=>call.command==='get_guide'&&call.id==='second'));
  await button.onclick();
  selected(true);
  assert.equal(get('guide-channel').value,'second');
  button.onclick();
  selected(false);
  await ctx.openGuide('test');
  selected(true);
  assert.equal(get('guide-channel').value,'test');
});

test('an expanded guide follows a live tune after the playback request',async()=>{
  const {ctx,get,calls}=rig();
  await ctx.openGuide();
  await vm.runInContext("channels.push({id:'second',name:'第二台',group:'新闻',routes:1});play(channels[1]);",ctx);
  assert.ok(calls.some(call=>call.command==='get_guide'&&call.id==='second'));
  const tuned=calls.findIndex(call=>call.command==='tune'&&call.id==='second');
  const guide=calls.findIndex(call=>call.command==='get_guide'&&call.id==='second');
  assert.ok(tuned>=0&&tuned<guide);
  assert.equal(ctx.dateKey(calls[guide].dayStart),get('guide-date').value);
  assert.equal(ctx.dateKey(calls[guide].dayEnd-1),get('guide-date').value);
  assert.notEqual(ctx.dateKey(calls[guide].dayEnd),get('guide-date').value);
});

test('unrecognised live-only sources have no automatic replay controls',async()=>{
  const {ctx,get,result}=rig();result.replayDays=0;
  await ctx.openGuide();
  assert.equal(get('replay-controls').hidden,true);
  assert.equal(get('guide-days').children.length,0);
});

test('live progress is elapsed EPG time, never stream uptime or the sidebar selection',()=>{
  const {ctx,get}=rig(),bar=get('programme-progress');
  vm.runInContext('activePlayback=true;channels[0].slot=[1000,4600]',ctx);
  get('guide-channel').value='other';
  ctx.updateProgrammeProgress({position:9,duration:60},2800);
  assert.equal(bar.value,.5);assert.equal(bar.hidden,false);assert.match(bar.title,/50%/);
  ctx.updateProgrammeProgress({},1000);assert.equal(bar.value,0);
  ctx.updateProgrammeProgress({},4600);assert.equal(bar.hidden,true);
  vm.runInContext('channels[0].slot=null',ctx);
  ctx.updateProgrammeProgress({position:30,duration:60},2000);assert.equal(bar.hidden,true);
  ctx.setReplay({start:1000,end:4600,title:'时段回看'});
  ctx.updateProgrammeProgress({position:900},3800);assert.equal(bar.value,.25);
  ctx.updateProgrammeProgress({position:9999},3800);assert.equal(bar.value,1);
  vm.runInContext('activePlayback=false',ctx);ctx.updateProgrammeProgress({position:900});assert.equal(bar.hidden,true);
});

test('selecting the same live channel refreshes today, including an overnight programme, and rejects a late result',async()=>{
  const {ctx,get,result}=rig();
  const midnight=new Date().setHours(0,0,0,0)/1000;
  await ctx.openGuide();await get('guide-days').children[1].onclick();
  const original=ctx.call;let deliver;
  ctx.call=()=>new Promise(resolve=>{deliver=resolve;});
  const old=ctx.renderGuide();ctx.call=original;
  result.programmes=[{start:midnight-200,end:result.now+30,title:'跨日直播',live:true}];
  await vm.runInContext('play(channels[0])',ctx);
  deliver({...result,programmes:[]});await old;
  assert.equal(get('guide-date').value,ctx.dateKey(result.now));
  assert.equal(get('guide-rows').children[0].children[0].children[2].textContent,'正在直播');
});

test('future programme: reserve, cancel, remind at T-60 once and tune live only on click',async()=>{
  const {ctx,get,result,calls}=rig(),start=result.now+120;
  result.programmes=[{start,end:start+600,title:'未来'}];
  get('guide-date').value=ctx.dateKey(start);get('guide-channel').value='test';
  await ctx.renderGuide();
  const button=get('guide-rows').children[0].children[0].children[2];
  assert.equal(button.textContent,'预约');await button.onclick();assert.equal(button.textContent,'取消预约');
  await button.onclick();ctx.showProgrammeNotices(start-60);assert.equal(get('programme-notices').hidden,true);
  await button.onclick();ctx.showGuide(false);
  const list=get('programme-notices');ctx.showProgrammeNotices(start-61);assert.equal(list.hidden,true);
  ctx.showProgrammeNotices(start-60);assert.equal(list.hidden,false);const first=list.children[0];
  ctx.showProgrammeNotices(start-1);assert.equal(list.children.length,1);assert.equal(list.children[0],first);
  assert.equal(calls.some(c=>c.command==='tune'),false);
  ctx.playListedChannel=c=>ctx.play(c);
  await first.children[0].onclick();assert.equal(list.hidden,true);
  assert.equal(calls.find(c=>c.command==='tune').id,'test');assert.equal(calls.some(c=>c.command==='replay'),false);
});

test('simultaneous reservations expire, dismiss independently, and cannot jump to the same ID on a wrong source',async()=>{
  const {ctx,get,result}=rig(),start=result.now+20;
  for(const source of ['other','qa'])await ctx.updateReservations({source,id:'test',start,cancel:false});
  const list=get('programme-notices');assert.equal(list.children.length,2);
  ctx.switchSource=async()=>{};ctx.playListedChannel=()=>assert.fail('wrong source');
  await list.children[0].children[0].onclick();assert.match(get('message').textContent,/预约频道不可用/);
  await list.children[0].children[1].onclick();assert.equal(list.children.length,1);
  ctx.showProgrammeNotices(start);assert.match(list.children[0].children[0].children[0].textContent,/正在直播/);
  ctx.showProgrammeNotices(start+60);assert.equal(list.hidden,true);
});

test('a destructive reset clears the hidden guide, labels and pending requests',async()=>{
  const {ctx,get,result}=rig();
  await ctx.openGuide();
  await get('guide-days').children[1].onclick();
  get('replay-tvod').checked=true;get('replay-duration').value='180';
  await get('replay-start').onclick();
  let deliver;ctx.call=()=>new Promise(resolve=>{deliver=resolve;});
  const pending=ctx.renderGuide();ctx.showGuide(false);ctx.resetSourceView();
  deliver(result);await pending;
  for(const key of ['guide-days','guide-rows','guide-channel','route'])assert.equal(get(key).children.length,0);
  for(const key of ['replay-controls','return-live','view-return'])assert.equal(get(key).hidden,true);
  assert.equal(get('replay-start').onclick,null);assert.equal(get('replay-tvod').checked,false);
  assert.equal(get('replay-duration').value,'60');assert.equal(get('guide-date').min,'');
  assert.equal(get('now-title').textContent,'选择频道，开始观看');assert.equal(get('info-title').textContent,'暂无节目信息');
  assert.equal(vm.runInContext('current===null && activeReplay===null && !activePlayback',ctx),true);
});

test('browsing another source keeps playback and returns to the original channel even for identical IDs',async()=>{
  const {ctx,get,calls,result}=rig();
  await ctx.play(vm.runInContext('channels[0]',ctx),1,{start:result.now-3600,end:result.now-1800,title:'Archive'});
  vm.runInContext(`subtitleWanted=true;resetSourceView(true);catalogSource='other';channels=[{id:'test',name:'Other'}];channelIndex.set('test',channels[0]);`,ctx);
  await ctx.readStatus();
  assert.equal(vm.runInContext('subtitleWanted&&activePlayback&&current===null&&playingChannel().name',ctx),'测试频道');
  assert.equal(get('info-title').textContent,'Archive');assert.equal(get('return-live').hidden,false);
  await ctx.retune(1,vm.runInContext('activeReplay',ctx));
  assert.deepEqual(calls.filter(c=>c.command==='tune').at(-1),{command:'tune',sourceId:'qa',id:'test',route:1,resumeArchive:true});
  await get('return-live').onclick();
  assert.deepEqual(calls.filter(c=>c.command==='tune').at(-1),{command:'tune',sourceId:'qa',id:'test',route:1,resumeArchive:false});
  assert.equal(vm.runInContext('current===null&&activePlayback&&!activeReplay',ctx),true);
});

test('persistent EOF makes one automatic return attempt and still allows manual retry',async()=>{
  const options={playback:{phase:'idle',ended:true},rejectTune:true};
  const {ctx,get,calls,result}=rig(options);
  const replay={start:result.now-3600,end:result.now-1800,title:'Archive'};
  await ctx.openGuide();
  await ctx.play(vm.runInContext('channels[0]',ctx),1,replay);
  const tick=async()=>{await ctx.readStatus();await new Promise(resolve=>setImmediate(resolve));};
  await tick();await tick();await tick();
  const tunes=()=>calls.filter(v=>v.command==='tune');
  assert.equal(tunes().length,1);
  assert.equal(tunes()[0].route,1);
  assert.equal(get('return-live').hidden,false);
  options.rejectTune=false;
  await get('return-live').onclick();
  await tick();
  assert.equal(tunes().length,2);
  assert.equal(get('return-live').hidden,true);
  await ctx.play(vm.runInContext('channels[0]',ctx),1,replay);
  await tick();await tick();
  assert.equal(tunes().length,3);
  assert.equal(get('return-live').hidden,true);
});


test('a stale failure message cannot undo an explicit subtitle restart',async()=>{
  const {ctx,get,calls}=rig();
  vm.runInContext("activePlayback=true;lastStatus={profileSubtitles:true,captions:{enabled:false,status:'连续失败，字幕已停止'}}",ctx);
  await get('captions-toggle').onclick();
  assert.equal(vm.runInContext('subtitleWanted',ctx),true);
  assert.deepEqual(calls.filter(c=>c.command==='captions_enable').map(c=>c.enabled),[true]);
  ctx.updateCaptions({profileSubtitles:true,playback:{phase:'playing'},captions:{enabled:true,status:'正在重试'}});
  await get('captions-toggle').onclick();
  assert.equal(vm.runInContext('subtitleWanted',ctx),false);
  assert.deepEqual(calls.filter(c=>c.command==='captions_enable').map(c=>c.enabled),[true,false]);
});


test('automatic subtitles follow consent, channel generation and manual opt-out, not recording',async()=>{
  const {ctx,calls}=rig();
  const data={session:{generation:1,epoch:0},autoCaptions:true,captionRevision:1,profileSubtitles:false,playback:{phase:'playing'},captions:{enabled:false}};
  const changes=()=>calls.filter(c=>c.command==='captions_enable').map(c=>c.enabled);
  const sync=async()=>{ctx.updateCaptions(data);await new Promise(resolve=>setImmediate(resolve));};
  await sync();assert.deepEqual(changes(),[]);
  data.profileSubtitles=true;await sync();assert.deepEqual(changes(),[true]);
  await ctx.setCaptions(false,false,data.session);
  data.session.epoch++;data.captionRevision++;await sync();assert.deepEqual(changes(),[true,false]);
  data.session.generation++;await sync();assert.deepEqual(changes(),[true,false,true]);
  data.captions.enabled=true;data.autoCaptions=false;await sync();assert.deepEqual(changes(),[true,false,true,false]);
});

test('repeated keys advance from the pending choice and do not use another source cursor',()=>{
  const {ctx}=rig();
  vm.runInContext(`filtered=['a','b','c','d'].map(id=>({id}));current='a';
    function playListedChannel(c){pendingTune=++tuneSerial;return c.id;}`,ctx);
  assert.equal(ctx.switchChannel(1),'b');
  assert.equal(ctx.switchChannel(1),'c');
  assert.equal(ctx.switchChannel(-1),'b');
  vm.runInContext("catalogSource='new';current=null;",ctx);
  assert.equal(ctx.switchChannel(-1),'d');
});

function key(ctx,name,extra={}){
  const e={key:name,code:name,target:{tagName:'BODY'},preventDefault(){this.defaultPrevented=true;},...extra};
  ctx.playbackKey(e);return !!e.defaultPrevented;
}
test('native video stays hidden through pending, stale, loading and failed sessions',()=>{
  const {ctx}=rig();
  vm.runInContext(`activePlayback=true;session={generation:2,epoch:0};
    lastStatus={session:{generation:1},playback:{phase:'playing'}}`,ctx);
  assert.equal(ctx.videoReady(),false);
  for(const phase of ['loading','failed','idle','playing']){
    vm.runInContext(`lastStatus={session,playback:{phase:'${phase}'}}`,ctx);
    assert.equal(ctx.videoReady(),phase==='playing');
  }
  vm.runInContext('pendingTune=5',ctx);assert.equal(ctx.videoReady(),false);
});
test('double Enter toggles once, ignores repeats, editing and slow presses',()=>{
  const {ctx}=rig();let toggles=0,timeout;
  ctx.toggleFullscreen=()=>++toggles;
  ctx.setTimeout=(fn,ms)=>{assert.equal(ms,400);timeout=fn;};
  assert.equal(key(ctx,'Enter',{target:{tagName:'INPUT'}}),false);
  key(ctx,'Enter');key(ctx,'Enter',{repeat:true});assert.equal(toggles,0);
  timeout();key(ctx,'Enter');assert.equal(toggles,0);
  key(ctx,'Enter');assert.equal(toggles,1);
  key(ctx,'Enter');key(ctx,'Enter');assert.equal(toggles,2);
  ctx.document.querySelector=()=>({});assert.equal(key(ctx,'Enter'),false);
});
test('Enter on a focused channel defers a single tune and never retunes on double Enter',()=>{
  const {ctx}=rig();let tunes=0,toggles=0,fire;
  const row={tagName:'DIV',classList:{contains:name=>name==='channel-row'},click:()=>++tunes};
  ctx.document.activeElement=row;
  ctx.toggleFullscreen=()=>++toggles;
  ctx.setTimeout=fn=>{fire=fn;return 1;};ctx.clearTimeout=()=>{fire=null;};
  assert.ok(key(ctx,'Enter',{target:row}));assert.equal(tunes,0);
  key(ctx,'Enter',{target:row});assert.equal(fire,null);assert.equal(toggles,1);
  assert.equal(tunes,0);key(ctx,'Enter',{target:row});fire();assert.equal(tunes,1);
  key(ctx,'Enter',{target:row});ctx.document.activeElement=null;fire();assert.equal(tunes,1);
});
test('consecutive 15-second steps use the new epoch and cannot spill into another channel',async()=>{
  const {ctx,calls}=rig();
  vm.runInContext(`activePlayback=true;lastStatus={session,playback:{phase:'playing'}};
    call=async (command,args)=>{log(args);return {...args.session,epoch:args.session.epoch+1};}`,ctx);
  ctx.log=args=>calls.push(args);
  key(ctx,'ArrowLeft');key(ctx,'ArrowLeft');key(ctx,'ArrowRight');
  await vm.runInContext('seekWork',ctx);
  assert.deepEqual(calls.map(c=>[c.value,c.session.epoch]),[[-15,0],[-15,1],[15,2]]);
  key(ctx,'ArrowLeft');vm.runInContext('tuneSerial++',ctx);
  await vm.runInContext('seekWork',ctx);assert.equal(calls.length,3);
});

test('video capture uses the active session and ignores repeats, edits and pending tunes',async()=>{
  const {ctx,calls,get}=rig();
  vm.runInContext(`activePlayback=true;lastStatus={session,playback:{phase:'playing'}};`,ctx);
  const press=(extra={})=>key(ctx,'r',{code:'KeyR',...extra});
  press({repeat:true});press({target:{tagName:'INPUT'}});
  vm.runInContext('pendingTune=2',ctx);press();
  assert.equal(calls.length,0);
  vm.runInContext('pendingTune=0',ctx);
  press();press();
  await new Promise(resolve=>setImmediate(resolve));
  const cmds=()=>calls.filter(c=>c.command==='control').map(c=>c.action);
  assert.deepEqual(cmds(),['record-start']);
  vm.runInContext('lastStatus.playback.recording=true;lastStatus.playback.recording_seconds=62;updateRecording(lastStatus.playback)',ctx);
  assert.equal(get('record-video').textContent,'01:02');
  assert.equal(get('view-record').textContent,'01:02');
  await get('view-record').onclick();
  assert.deepEqual(cmds(),['record-start','record-stop']);
  await get('recordings').onclick();
  assert.equal(calls.at(-1).command,'open_recordings');
});

test('normal recording uses just the badge, with a short notice after saving',async()=>{
  const {ctx,get,calls}=rig();
  vm.runInContext("activePlayback=true;lastStatus={session,playback:{phase:'playing'}}",ctx);
  ctx.updateRecording({recording:false,recording_message:'录像已保存'});
  const p={recording:true,recording_pending:true,recording_message:null};
  ctx.updateRecording(p);
  assert.equal(get('record-notice').hidden,true);
  assert.equal(get('record-indicator').hidden,true);
  assert.equal(get('record-video').textContent,'准备中');
  Object.assign(p,{recording_pending:false,recording_seconds:3});
  ctx.updateRecording(p);
  assert.equal(get('record-indicator').hidden,false);
  assert.equal(get('record-indicator').textContent,'00:03');
  assert.equal(get('record-notice').hidden,true);
  const saved={recording:false,recording_message:'录像已保存'};
  ctx.updateRecording(saved);
  assert.equal(get('record-notice').hidden,false);
  assert.equal(get('record-indicator').hidden,true);
  assert.equal(get('record-video').disabled,false);
  assert.equal(get('record-message').textContent,'录像已保存');
  await get('record-open').onclick();
  assert.equal(calls.at(-1).command,'open_recordings');
  get('record-dismiss').onclick();
  ctx.updateRecording(saved);
  assert.equal(get('record-notice').hidden,true);
});
