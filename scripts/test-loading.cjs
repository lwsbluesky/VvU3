'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {createLoadingOverlay}=require('../ui/loading.js');
function rig(){
  const changes=[],timers=new Map();let id=0;
  const overlay=createLoadingOverlay({onChange:v=>changes.push(v),schedule(fn,ms){timers.set(++id,{fn,ms});return id;},unschedule:n=>timers.delete(n)});
  return {overlay,changes,timers};
}
test('startup is immediately visible and allows a full hop and blink',()=>{
  const {overlay,changes,timers}=rig();overlay.startup();
  assert.deepEqual(changes,[true]);assert.equal(timers.size,1);
  const timer=timers.get(1);assert.ok(timer.ms>=1100&&timer.ms<2000);
  timer.fn();assert.deepEqual(changes,[true,false]);assert.equal(timers.size,0);
});
test('duplicate startup notifications cannot extend or repeat the intro',()=>{
  const {overlay,changes,timers}=rig();overlay.startup();overlay.startup();
  assert.equal(timers.size,1);timers.get(1).fn();overlay.startup();
  assert.deepEqual(changes,[true,false]);assert.equal(timers.size,0);
});
test('playback dismisses the intro, and even a stale timeout cannot bring it back',()=>{
  const {overlay,changes,timers}=rig();overlay.startup();const timeout=timers.get(1).fn;
  overlay.cancel();overlay.cancel();timeout();overlay.startup();
  assert.deepEqual(changes,[true,false]);assert.equal(timers.size,0);
});
test('tuning before native handoff suppresses the animation for this launch',()=>{
  const {overlay,changes,timers}=rig();overlay.cancel();overlay.startup();
  assert.deepEqual(changes,[]);assert.equal(timers.size,0);
});
