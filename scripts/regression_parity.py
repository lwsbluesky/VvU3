"""Supplementary acceptance checks against the release EXE and existing V1 feature inventory."""
from regression_desktop import *
import regression_desktop as qa
qa.CASE_FILE=OUT/'parity.json'
with portable() as folder,station(folder) as srv:
    with app(folder) as p:
        js=p.evaluate
        def cmd(name,**kw):return invoke(p,name,**kw)
        def st():return cmd('status')['playback']
        def cat():return cmd('get_catalog')
        def key(k):js("k=>document.body.dispatchEvent(new KeyboardEvent('keydown',{key:k,bubbles:true,cancelable:true}))",k)
        def ctrl(action,value=0):cmd('control',session=cmd('status')['session'],action=action,value=value)
        def loaded():return wait(lambda:st()['width']>0 and st()['position']>.4)
        def save(**kw):cmd('save_settings',settings={**cmd('get_settings'),**kw})
        def menus():
            # Allow the list to settle before pressing. A row being replaced by
            # the virtualizer intentionally cancels an in-progress long press.
            wait(lambda:js("!pendingTune && !document.querySelector('dialog[open]') && !!document.querySelector('.channel-row')"))
            js("window.qaMenus=[];window.qaOriginal=showChannelMenu;showChannelMenu=async c=>qaMenus.push(c.id);void 0")
            try:
                xy=js("""(()=>{
                    const r=document.querySelector('.channel-row').getBoundingClientRect();
                    return {x:r.left+r.width/2,y:r.top+r.height/2}})()""")
                assert js('p=>!!document.elementFromPoint(p.x,p.y)?.closest(".channel-row")',xy),'channel row obscured'
                def mouse(typ,button):
                    p.send('Input.dispatchMouseEvent',type=typ,button=button,clickCount=1,**xy)
                mouse('mousePressed','right');mouse('mouseReleased','right')
                assert js('qaMenus.length===1'),'missing context menu'
                mouse('mousePressed','left')
                try:
                    assert js('!!press'),'long press not armed'
                    wait(lambda:js('qaMenus.length===2'),3)
                finally:mouse('mouseReleased','left')
                assert js('qaMenus[0]===qaMenus[1]')
            finally:
                js('showChannelMenu=qaOriginal;void 0')
        def single():
            n=cmd('import_text',text=srv.base+'/live.m3u8');assert n==1;js('loadCatalog()');js('play(channels[0])');loaded();return '单条地址播放进度正常'
        case('直播源','单一直播地址','直接导入一条 HLS 地址并播放','建为一台且视频进度推进',single)
        cmd('save_source',profile={'kind':'url','name':'QA','url':srv.base+'/list.m3u','logos':True,'subtitles':True,'catchup_days':7});cmd('refresh_guide');js('loadCatalog()');js('play(channels[0])');loaded()
        case('频道库','频道菜单触发','以记录器替代系统菜单，模拟右键及长按 650 毫秒','两个事件均传入同一频道',menus,'桌面＋模拟菜单')
        def keyboard():
            key(' ');wait(lambda:st()['paused']);key(' ');wait(lambda:not st()['paused']);key('ArrowDown');wait(lambda:cat()['current']==cat()['channels'][1]['id']);key('ArrowUp');wait(lambda:cat()['current']==cat()['channels'][0]['id']);loaded();key('m');key('m')
            js("$('search').dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true}))");time.sleep(.5);assert cat()['current']==cat()['channels'][0]['id']
            try:key('F11');wait(lambda:cmd('window_mode')['fullscreen'])
            finally:
                if cmd('window_mode')['fullscreen']:key('F11')
            wait(lambda:not cmd('window_mode')['fullscreen'])
        case('界面与窗口','键盘与焦点','发出空格、上下、M、F11；在搜索框再发方向键','播放暂停、上下切台、全屏往返，输入框不误切台',keyboard)
        def listen():
            cmd('audio_only',enabled=True);js('play(channels[1])');wait(lambda:st()['position']>.3);assert cmd('status')['audioOnly'] and st()['width']==0
            cmd('audio_only',enabled=False);loaded()
        case('播放控制','只听声音时切台','关闭视频轨，切换频道再恢复','切台后只听状态仍在，恢复后正常解码',listen)
        cmd('audio_only',enabled=False)
        def hints():
            # Exercise real language switching with a verified local fixture,
            # not a download of the default model or a network ASR service.
            md=folder/'data/models';md.mkdir(exist_ok=True)
            shutil.copyfile(FIX/'ggml-tiny.bin',md/'ggml-tiny.bin')
            (md/'tiny.ready').write_text(hashlib.sha256((md/'ggml-tiny.bin').read_bytes()).hexdigest())
            save(offline_model='tiny',language_models={})
            js("settingsView.language_action='prompt';updateLanguageNotice({suggested_language:'en',notice:12345})");assert js("!$('language-notice').hidden")
            js("$('language-dismiss').click();settingsView.language_action='dismiss';updateLanguageNotice({suggested_language:'ja',notice:12346})");wait(lambda:js("$('language-notice').hidden"),9)
            js("settingsView.language_action='auto';updateLanguageNotice({suggested_language:'de',notice:12347})");wait(lambda:cmd('get_settings')['asr_language']=='de' and js("settingsView.asr_language==='de' && $('language-notice').hidden"),12)
            js("settingsView.language_action='off';updateLanguageNotice({suggested_language:'en',notice:12348})");assert js("$('language-notice').hidden")
        case('AI 与字幕','语言提示四种模式','提供模拟语种建议；测试手动关闭、倒计时关闭、自动切换和关闭提示','提示状态正确，自动切换保存德语',hints,'桌面＋模拟建议')
        def language():
            save(language_models={'en':'tiny.en','ja':'base','de':'small'});assert cmd('get_settings')['language_models']=={'en':'tiny.en','ja':'base','de':'small'}
            return expect_error(lambda:save(language_models={'xx':'tiny'}),'语言模型')
        case('设置与模型','按语言覆盖模型','分别保存英、日、德模型，再提交非法语种','设置可回读，非法语种被拒',language)
        def finish():
            g=cmd('get_guide',id=cat()['channels'][0]['id']);pr=next(r for r in g['programmes'] if r['replay']);js('pr=>play(channels[0],0,pr)',pr);wait(lambda:st()['width']==480);loaded();ctrl('seek',32)
            wait(lambda:st()['phase']=='idle' or st()['paused'] or st()['width']==320,12);time.sleep(3)
            if not (st()['width']==320 and js("$('return-live').hidden")):
                raise AssertionError('等待结束后 3 秒仍未转直播；状态 '+st()['phase']+'，返回直播按钮可见='+str(js("!$('return-live').hidden")))
        case('七天回看','回看结束自动回直播（旧版 F35）','播放归档，跳至尾部，播完再等 3 秒','自动重新连接本台直播，隐藏返回按钮',finish)
        js('play(channels[1])');loaded();selected=cat()['current']
    with app(folder) as p:
        def resume():
            if cat()['current']!=selected:raise AssertionError('选第二台后直接关闭进程重启，未恢复该台')
        case('启动与数据','直接结束进程后保留当前频道','选中第二台，进程终止后重开同一目录，查看当前频道','仍选中上次播放的第二台',resume)
if any(r['status']!='通过' for r in rows):raise SystemExit(1)
