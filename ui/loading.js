'use strict';
function createLoadingOverlay({onChange,verify=()=>Promise.resolve(),now=()=>performance.now(),schedule=setTimeout,unschedule=clearTimeout}) {
  let visible=false,mode='idle',timer=null,revision=0;
  function display(value){
    if(visible===value)return;
    visible=value;onChange(value,mode);
  }
  function end(){
    ++revision;
    if(timer!==null)unschedule(timer);
    timer=null;mode='idle';display(false);
  }
  return {
    startup(){
      end();mode='startup';display(true);
      timer=schedule(end,600);
    },
    begin({audioOnly=false}={}){
      end();
      if(audioOnly)return;
      mode='tune';
      const token=revision,started=now();
      const check=async()=>{
        timer=null;
        // Recheck the decoder, not the last 750 ms UI snapshot. A quick tune
        // may already be ready even though no regular poll has seen it yet.
        try{await verify();}catch(_){}
        if(token!==revision)return;
        const elapsed=now()-started;
        if(elapsed<=1000){timer=schedule(check,1001-elapsed);return;}
        display(true);
        if(token===revision)timer=schedule(check,150);
      };
      timer=schedule(check,1001);
    },
    cancel:end,
    update({active,phase,buffering,audioOnly}){
      // Only an explicit tune arms the timer. Ordinary rebuffering, seeking
      // and status polls at startup cannot start or extend an animation.
      if(mode!=='tune')return;
      if(!active||audioOnly||phase==='idle'||phase==='failed'||(phase==='playing'&&!buffering))end();
    }
  };
}
if(typeof module!=='undefined')module.exports={createLoadingOverlay};
