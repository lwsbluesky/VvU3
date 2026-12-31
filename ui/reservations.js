'use strict';
let reservations=[],reservationWork=Promise.resolve(),noticeSignature='';
const reservedKeys=new Set();
const reservationKey=({source,id,start})=>JSON.stringify([source,id,start]);

function paintReservation(button){
  const booked=reservedKeys.has(button.dataset.reservation);
  button.textContent=booked?'取消预约':'预约';
  button.title=booked?'取消开播提醒':'开播前 1 分钟在播放器右上角提醒';
  button.setAttribute('aria-pressed',String(booked));
}
function bindReservation(button,source,id,start){
  const item={source,id,start};
  button.className='reserve';button.dataset.reservation=reservationKey(item);
  paintReservation(button);
  button.onclick=()=>attempt(async()=>{
    button.disabled=true;
    try{
      const cancel=reservedKeys.has(button.dataset.reservation);
      await updateReservations({...item,cancel});
      message(cancel?'已取消预约':'预约成功 · 播放器运行时，开播前 1 分钟提醒');
    }finally{button.disabled=false;}
  });
}
function updateReservations(change=null){
  // Serialize the initial read and edits so an older response cannot undo a click.
  const task=reservationWork.then(async()=>{
    reservations=await call('programme_reservations',{change});
    reservedKeys.clear();
    for(const item of reservations)reservedKeys.add(reservationKey(item));
    document.querySelectorAll('#guide-rows .reserve').forEach(paintReservation);
    showProgrammeNotices(Math.floor(Date.now()/1000));
  });
  reservationWork=task.catch(()=>{});
  return task;
}
async function tuneReservation(item){
  if(sourceSaving)throw new Error('正在切换直播源，请稍后再试');
  if(item.source!==catalogSource)await switchSource(item.source);
  // Channel IDs can be identical across subscriptions. Never fall through to
  // another source if the original source was removed or failed to open.
  const c=channelIndex.get(item.id);
  if(item.source!==catalogSource||!c)throw new Error('预约频道不可用，请检查直播源');
  if(!await playListedChannel(c))return false;
  // An existing secondary pane may have been playing a replay.
  if(current===c.id&&activeReplay)return play(c,activeReplay.route??0);
  return current===c.id;
}
function noticeCard(item,live){
  const card=document.createElement('div'),watch=document.createElement('button'),close=document.createElement('button');
  card.className='programme-notice';
  const label=document.createElement('span'),name=document.createElement('strong');
  label.textContent=`${live?'正在直播':'1 分钟内开播'} · ${guideTime(item.start)}　点击切台 →`;
  name.textContent=`${item.channel} · ${item.title}`;
  watch.title=name.textContent;watch.append(label,name);
  close.textContent='×';close.setAttribute('aria-label','关闭预约提醒');
  const handle=tune=>attempt(async()=>{
    watch.disabled=close.disabled=true;
    try{
      if(tune&&!await tuneReservation(item))return;
      const {source,id,start}=item;
      await updateReservations({source,id,start,cancel:true});
    }finally{watch.disabled=close.disabled=false;}
  });
  watch.onclick=()=>handle(true);close.onclick=()=>handle(false);
  card.append(watch,close);return card;
}
function showProgrammeNotices(now){
  const due=reservations.filter(r=>now>=r.start-60&&now<Math.min(r.end,r.start+60));
  const signature=due.map(r=>reservationKey(r)+(now>=r.start)).join('|');
  if(signature===noticeSignature)return;
  noticeSignature=signature;
  const list=$('programme-notices');
  list.replaceChildren(...due.map(item=>noticeCard(item,now>=item.start)));
  list.hidden=!due.length;
  refreshViewport();
}
function programmeTick(){
  const now=Math.floor(Date.now()/1000);
  showProgrammeNotices(now);
  void attempt(()=>refreshSchedule(now));
}
new ResizeObserver(refreshViewport).observe($('programme-notices'));
document.addEventListener('DOMContentLoaded',()=>attempt(()=>updateReservations()));
document.addEventListener('visibilitychange',programmeTick);
setInterval(programmeTick,1000);
