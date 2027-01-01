from pathlib import Path
from playwright.sync_api import sync_playwright
import json, os
root=Path(__file__).resolve().parents[1]
out=Path(os.environ.get('VVU3_QA_OUT',root/'reports'))
out.mkdir(parents=True,exist_ok=True)
with sync_playwright() as p:
 browser=p.chromium.launch(channel="msedge")
 page=browser.new_page(viewport={'width':1249,'height':973},device_scale_factor=1)
 errors=[]
 page.on('pageerror',lambda e: errors.append(str(e)))
 page.add_init_script('''
 window.mock={phase:'idle',buffering:false,delay:250,generation:0};
 const names=['Bloomberg TV 4K','Clarity 4K','ESPN 4K','ESPN 2 4K','Love Nature 4K','NESN 4K','Sportsnet 4K CA','Sportsnet ONE 4K','Stingray Festival 4K','Stingray NOW 4K'];
 const channels=names.map((name,i)=>({id:String(i),name,group:'4K 高清',routes:1,logo:true,now:['The Circuit','Lynx - Close Up','Live: College Football'][i%3]}));
 window.__TAURI__={core:{invoke:async(cmd,args)=>{
  const m=window.mock;
  if(cmd==='get_catalog'){
    if(!m.catalog)await new Promise(resolve=>m.catalog=resolve);
    return {channels,current:m.current};
  }
  if(cmd==='finish_startup'){m.handoff=true;return {};}
  if(cmd==='channel_menu'){m.menus=(m.menus||0)+1;return '';}
  if(cmd==='fullscreen'){m.fullscreen=!m.fullscreen;return;}
  if(cmd==='get_guide')return {programmes:[],now:Math.floor(Date.now()/1000),replayDays:7};
  if(cmd==='status')return {session:{generation:m.generation,epoch:0},playback:{phase:m.phase,buffering:m.buffering},captions:{},profileSubtitles:true};
  if(cmd==='get_settings')return {theme:'glass',record_captions:false,asr_mode:'offline',
    subtitle_size:28,subtitle_original_size:28,subtitle_color:'#74e4cf',subtitle_original_color:'#ffffff',
    subtitle_height:20,subtitle_width:90,subtitle_margin:30,subtitle_position:'bottom',
    subtitle_order:'below',subtitle_align:'center',target_language:'auto',epg_timezone_minutes:480,replay_shift_minutes:0};
  if(cmd==='multi_status'||cmd==='model_status'||cmd==='programme_reservations')return [];
  if(cmd==='list_sources')return {profiles:[{id:'test',name:'Gary',count:10}],selected:'test'};
  if(cmd==='window_mode')return {fullscreen:!!m.fullscreen,maximized:false};
  if(cmd==='channel_logo')return 'data:image/svg+xml,'+encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60"><text x="50" y="35" text-anchor="middle" font-family="Arial" font-weight="bold" font-size="17" fill="white">'+['Bloomberg','clarity','ESPN','ESPN 2','NATURE','NESN','SN 4K'][Number(args.id)%7]+'</text></svg>');
  if(cmd==='tune'){m.phase='loading';m.generation++;m.current=args.id;setTimeout(()=>{m.phase='playing'},m.delay);return {generation:m.generation,epoch:0};}
  return null;
 }}};
 ''')
 page.goto((root/'ui/index.html').as_uri())
 page.wait_for_function("mock.handoff && isLoading",timeout=3000)
 assert page.locator('.brand-animation').is_visible()
 mascot=page.locator('.companion')
 if not page.evaluate("matchMedia('(prefers-reduced-motion:reduce)').matches"):
  # Sample two known frames of the active CSS animation. A busy background
  # desktop can skip any particular wall-clock frame between browser calls.
  assert mascot.evaluate("""e=>{
    const intro=e.getAnimations().find(a=>a.animationName==='intro-arrive');
    if(!intro || !['running','finished'].includes(intro.playState))return false;
    const t=intro.currentTime;
    const frame=ms=>{intro.currentTime=ms;return getComputedStyle(e).transform};
    const first=frame(20),second=frame(250);
    intro.currentTime=t;
    return first!==second && first!=='none';
  }""")
 assert not page.evaluate("performance.getEntriesByName('catalog-ready').length")
 # Even with the catalog request paused, the first menu click must work.
 page.locator('#diagnostics-open').click()
 page.locator('#diagnostics-dialog [data-close]').click()
 page.evaluate('mock.catalog()')
 page.wait_for_function('!isLoading && channels.length===10')
 assert page.locator('.companion').evaluate('e=>e.complete&&e.naturalWidth>0')
 assert not page.locator('#primary-slot').evaluate("e=>e.classList.contains('waiting')")
 page.screenshot(path=str(out/'ui-restored-startup.png'))
 # Re-rendering while a press is in progress must not leave a stale popup.
 row=page.locator('.channel-row').nth(0)
 row.hover();page.mouse.down();page.evaluate('renderRows()');page.mouse.up()
 page.wait_for_timeout(730)
 assert page.evaluate('!mock.menus')
 row.hover();page.mouse.down();page.wait_for_timeout(710);page.mouse.up()
 assert page.evaluate('mock.menus===1 && mock.generation===0')
 page.evaluate('mock.delay=250')
 page.locator('.channel-row').nth(0).click()
 page.wait_for_timeout(1150)
 assert not page.locator('#primary-slot').evaluate("e=>e.classList.contains('waiting')")
 page.evaluate('mock.buffering=true')
 page.wait_for_timeout(1600)
 assert not page.locator('.brand-animation').is_visible()
 page.evaluate('mock.buffering=false')
 page.evaluate('mock.delay=3500')
 page.locator('.channel-row').nth(1).click()
 page.wait_for_timeout(700)
 assert not page.locator('#primary-slot').evaluate("e=>e.classList.contains('waiting')")
 page.wait_for_timeout(450)
 assert not page.locator('#primary-slot').evaluate("e=>e.classList.contains('waiting')")
 assert not page.locator('.brand-animation').is_visible()
 page.screenshot(path=str(out/'ui-restored-loading.png'))
 page.wait_for_timeout(3100)
 assert not page.locator('#primary-slot').evaluate("e=>e.classList.contains('waiting')")
 results=[]
 for width,height in [(1249,973),(1200,780),(900,620)]:
  page.set_viewport_size({'width':width,'height':height});page.wait_for_timeout(100)
  metrics=page.evaluate('''()=>{const b=s=>{const r=document.querySelector(s).getBoundingClientRect();return {x:r.x,y:r.y,right:r.right,bottom:r.bottom,width:r.width,height:r.height}};return {header:b('.topbar'),actions:b('.top-actions'),video:b('#video-surface'),footer:b('.main-footer'),main:b('main'),guide:b('#guide-panel'),scroll:document.documentElement.scrollWidth}}''')
  assert metrics['actions']['right']<=width,metrics
  assert metrics['footer']['bottom']<=height,metrics
  assert metrics['video']['height']>=140,metrics
  assert metrics['main']['right']<metrics['guide']['x']<metrics['guide']['right']<=width,metrics
  assert metrics['scroll']<=width,metrics
  page.screenshot(path=str(out/('ui-restored-'+str(width)+'.png')))
  # The extra action must wrap at narrow widths without hiding progress or status.
  page.evaluate('''()=>{
    const t=Date.now()/1000;channelIndex.get(current).slot=[t-1800,t+1800];updateProgrammeProgress();
    renderPanes([{videoId:2,index:1,id:channels[2].id,name:channels[2].name}]);
  }''')
  assert page.evaluate('''()=>{
    const main=document.querySelector('main').getBoundingClientRect();
    return ['multi-exit','programme-progress','message','record-video','recordings'].every(id=>{
      const el=$(id),r=el.getBoundingClientRect();
      return r.width>0 && r.height>0 && r.bottom<=main.bottom && r.right<=main.right
        && el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
    });
  }'''),(width,height)
  page.evaluate('renderPanes([])')
  assert page.locator('#multi-exit').is_hidden()
  page.locator('#settings-open').click()
  for panel in ['playback','speech','translation','style']:
   page.locator(f'[aria-controls="settings-{panel}"]').click()
   assert page.locator(f'#settings-{panel}').is_visible()
   assert page.locator('#settings-content').evaluate('e=>e.scrollWidth<=e.clientWidth')
   page.locator('#settings-content').evaluate('e=>e.scrollTop=e.scrollHeight')
   page.locator('#settings-save').click(trial=True)
   page.locator('#settings-dialog [data-close]').click(trial=True)
  page.locator('#settings-content').evaluate('e=>e.scrollTop=0')
  page.screenshot(path=str(out/f'settings-style-{width}.png'))
  page.locator('#settings-dialog [data-close]').click()
  results.append({'size':[width,height],**metrics})
 guide=page.locator('#guide-open')
 assert guide.get_attribute('aria-pressed')=='true' and page.locator('#guide-panel').is_visible()
 guide.click()
 page.locator('.channel-row').nth(2).click()
 assert guide.get_attribute('aria-pressed')=='false' and page.locator('#guide-panel').is_hidden()
 guide.click()
 assert page.locator('#guide-panel').is_visible() and page.locator('#guide-channel').input_value()=='2'
 page.locator('#guide-close').click()
 assert guide.get_attribute('aria-pressed')=='false' and page.locator('#guide-panel').is_hidden()
 # Confirm that the management and confirmation controls are usable at minimum width.
 page.locator('#source-manage').click()
 page.locator('#source-manager').wait_for()
 page.evaluate("""()=>{
    sourceData.profiles=Array.from({length:35},(_,i)=>({id:i?String(i):'test',name:i?'测试频道组 '+i:'多语言与高清线路 · '.repeat(36),kind:'url',count:4000,updated:1798500000,updateHours:6}));
    renderSources();
 }""")
 assert page.locator('.source-item').count()==35
 assert page.locator('.source-item[aria-current]').count()==1
 assert page.evaluate("$('source-list').scrollWidth <= $('source-list').clientWidth && $('source-list').scrollHeight > $('source-list').clientHeight")
 page.locator('#source-search').fill('频道组 34')
 assert page.locator('.source-item').count()==1
 page.locator('.source-actions button').last.click()
 page.locator('#delete-cancel').click()
 assert page.locator('#source-manager').is_visible()
 page.locator('#source-add').click()
 assert page.locator('#source-delete').is_hidden()
 assert page.locator('#source-save').evaluate('e=>e.getBoundingClientRect().bottom<=innerHeight')
 page.locator('#source-dialog [data-dismiss]').click()
 page.locator('#source-manager [data-dismiss]').click()
 assert not errors,errors
 (out/'ui-restored-checks.json').write_text(json.dumps({'passed':True,'errors':errors,'layouts':results},ensure_ascii=False,indent=2),encoding='utf-8')
 print('UI checks passed: startup with stalled catalog, menu input, cancelled and long presses, fast tune, buffering, slow tune, recovery, 1249/1200/900 layouts and narrow source manager')
 browser.close()
