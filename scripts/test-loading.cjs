'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {createLoadingOverlay}=require('../ui/loading.js');
function rig(){
  let clock=0,next=0;const timers=new Map(),changes=[];let verify=async()=>{};
  const overlay=createLoadingOverlay({onChange:v=>changes.push(v),now:()=>clock,schedule:(fn,ms)=>{timers.set(++next,{fn,at:clock+ms});return next;},unschedule:id=>timers.delete(id),verify:()=>verify()});
  return {overlay,changes,setVerify:fn=>verify=fn,async advance(ms){const target=clock+ms;for(;;){const due=[...timers].filter(([,t])=>t.at<=target).sort((a,b)=>a[1].at-b[1].at)[0];if(!due)break;clock=due[1].at;timers.delete(due[0]);await due[1].fn();}clock=target;}};
}
test('startup appears immediately and ends without playback',async()=>{const r=rig();r.overlay.startup();assert.deepEqual(r.changes,[true]);await r.advance(600);assert.deepEqual(r.changes,[true,false]);});
test('fast tune never flashes, including completion between status polls',async()=>{const r=rig();r.overlay.begin();r.setVerify(async()=>r.overlay.update({active:true,phase:'playing'}));await r.advance(1100);assert.deepEqual(r.changes,[]);});
test('strictly more than one second, hides immediately on ready',async()=>{const r=rig();r.overlay.begin();await r.advance(1000);assert.deepEqual(r.changes,[]);await r.advance(1);assert.deepEqual(r.changes,[true]);r.overlay.update({active:true,phase:'playing'});assert.deepEqual(r.changes,[true,false]);});
test('rapid tuning resets the deadline',async()=>{const r=rig();r.overlay.begin();await r.advance(900);r.overlay.begin();await r.advance(900);assert.deepEqual(r.changes,[]);await r.advance(101);assert.deepEqual(r.changes,[true]);});
test('stopping or failing cancels a pending or visible overlay',async()=>{for(const ms of [500,1200]){const r=rig();r.overlay.begin();await r.advance(ms);r.overlay.cancel();await r.advance(2000);assert.notEqual(r.changes.at(-1),true);}});
test('later buffering and seeks do not restart the mascot',async()=>{
  const r=rig();r.overlay.begin();r.overlay.update({active:true,phase:'playing'});
  r.overlay.update({active:true,phase:'playing',buffering:true});await r.advance(5000);
  r.overlay.update({active:true,phase:'loading'});await r.advance(2000);
  assert.deepEqual(r.changes,[]);
});
test('startup is visible through idle polls; the first tune starts a fresh deadline',async()=>{
  const r=rig();r.overlay.startup();r.overlay.update({active:false,phase:'idle'});await r.advance(300);
  assert.deepEqual(r.changes,[true]);r.overlay.begin();await r.advance(1000);
  assert.deepEqual(r.changes,[true,false]);await r.advance(1);
  assert.deepEqual(r.changes,[true,false,true]);
  r.overlay.update({active:true,phase:'failed'});await r.advance(2000);
  assert.deepEqual(r.changes,[true,false,true,false]);
});
test('exactly one second is still fast',async()=>{
  const r=rig();r.overlay.begin();await r.advance(1000);
  r.overlay.update({active:true,phase:'playing'});await r.advance(1000);assert.deepEqual(r.changes,[]);
});
test('a slow tune is rechecked promptly after the threshold',async()=>{
  const r=rig();r.overlay.begin();await r.advance(1001);
  r.setVerify(()=>r.overlay.update({active:true,phase:'playing'}));await r.advance(150);
  assert.deepEqual(r.changes,[true,false]);
});
test('audio only never displays buffering animation',async()=>{const r=rig();r.overlay.begin();r.overlay.update({active:true,phase:'loading',audioOnly:true});await r.advance(2000);assert.deepEqual(r.changes,[]);});
test('cancel invalidates an in-flight readiness check',async()=>{const r=rig();let finish;r.setVerify(()=>new Promise(resolve=>finish=resolve));r.overlay.begin();const advancing=r.advance(1001);r.overlay.cancel();finish();await advancing;assert.deepEqual(r.changes,[]);});

test('audio-only switches do not arm a timer even while tune is pending',async()=>{
  const r=rig();r.overlay.begin({audioOnly:true});await r.advance(2000);assert.deepEqual(r.changes,[]);
});
test('an old readiness check cannot show a mascot after another tune',async()=>{
  const r=rig();let finish;r.setVerify(()=>new Promise(resolve=>finish=resolve));
  r.overlay.begin();const advancing=r.advance(1001);r.overlay.begin();finish();await advancing;
  r.setVerify(async()=>{});await r.advance(1000);assert.deepEqual(r.changes,[]);
  await r.advance(1);assert.deepEqual(r.changes,[true]);
});
