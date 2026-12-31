'use strict';
// Only the initial native-to-WebView handoff can show the intro. A tune or
// stop can dismiss it early, but nothing in the playback loop can arm it.
function createLoadingOverlay({onChange,schedule=setTimeout,unschedule=clearTimeout}) {
  let finished=false,timer=null;
  function cancel(){
    finished=true;
    if(timer===null)return;
    unschedule(timer);timer=null;
    onChange(false);
  }
  return {
    startup(){
      if(finished||timer!==null)return;
      timer=schedule(cancel,1350);
      onChange(true);
    },
    cancel
  };
}
if(typeof module!=='undefined')module.exports={createLoadingOverlay};
