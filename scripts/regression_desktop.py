"""Exercise the release WebView and native player in a disposable portable directory."""
from pathlib import Path
from contextlib import contextmanager
import websocket
from datetime import datetime,timezone,timedelta
import time, json, os, hashlib, socket, subprocess, tempfile, shutil, threading, http.server, gzip, urllib.request, urllib.parse, sys
from feature_fixture_server import png
ROOT=Path(__file__).resolve().parents[1]
OUT=Path(os.environ.get('VVU3_QA_OUT',ROOT/'reports/regression-20261230/evidence'))
OUT.mkdir(parents=True,exist_ok=True)
VERSION=json.loads((ROOT/'src-tauri/tauri.conf.json').read_text(encoding='utf-8-sig'))['version']
PORTABLE=ROOT/f'dist/VvU3-V{VERSION}-Portable'
RELEASE=PORTABLE if os.environ.get('VVU3_QA_PUBLISHED')=='1' else ROOT/'target/release'
LIBRARIES=RELEASE if (RELEASE/'portable.flag').is_file() else ROOT/'runtime'
FIX=ROOT/'reports/fixtures'
EXE=RELEASE/'vvu3.exe'
PROOF=hashlib.sha256(EXE.read_bytes()).hexdigest()
@contextmanager
def app(folder, *, env_overrides=None):
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0)); port=sock.getsockname()[1]
    env={k:v for k,v in os.environ.items() if not k.upper().startswith(('VVU3_','WEBVIEW2_'))}
    env.update(env_overrides or {})
    env.update(WEBVIEW2_USER_DATA_FOLDER=str(folder/'test-webview'),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=f'--remote-debugging-port={port} --remote-debugging-address=127.0.0.1 --disable-background-networking')
    si=subprocess.STARTUPINFO();si.dwFlags|=subprocess.STARTF_USESHOWWINDOW;si.wShowWindow=0
    proc=subprocess.Popen([str(folder/'vvu3.exe')],cwd=folder,env=env,startupinfo=si,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
    browser=None
    try:
        for _ in range(125):
            if proc.poll() is not None:raise RuntimeError('Test application stopped during startup')
            try:
                with urllib.request.urlopen(f'http://127.0.0.1:{port}/json/list',timeout=.5) as r:
                    targets=[item for item in json.load(r) if 'tauri.localhost' in item.get('url','')]
                    if targets:break
            except OSError:pass
            time.sleep(.16)
        else:raise RuntimeError('WebView test instance not ready')
        browser=websocket.create_connection(targets[0]['webSocketDebuggerUrl'],timeout=22,suppress_origin=True)
        class Page:
            pid=proc.pid
            ticket=0
            def send(self,method,**params):
                self.ticket+=1
                browser.send(json.dumps(dict(id=self.ticket,method=method,params=params)))
                while True:
                    msg=json.loads(browser.recv())
                    if msg.get('id')==self.ticket:break
                result=msg.get('result',{})
                if 'exceptionDetails' in result or 'error' in msg:
                    raise ValueError(str(result.get('result',{}).get('value','Evaluation error'))[:110])
                return result
            def evaluate(self,js,*args):
                if args:js='('+js+')('+json.dumps(args[0])+')'
                result=self.send('Runtime.evaluate',expression=js,awaitPromise=True,returnByValue=True,userGesture=True)
                return result['result'].get('value')
        page=Page()
        wait(lambda:page.evaluate("!!window.__TAURI__?.core?.invoke && !!document.querySelector('#primary-slot')"),25)
        yield page
    finally:
        if browser:
            try:browser.close()
            except Exception:pass
        if proc.poll() is None:proc.terminate()
        # TerminateProcess is asynchronous. Wait for Windows to release the
        # fixture before a restart reuses its profile, even under build load.
        try:
            proc.wait(timeout=6)
        except subprocess.TimeoutExpired:
            print('Waiting for Windows to finish terminating the test player', flush=True)
            proc.wait(timeout=14)
        time.sleep(.8)
@contextmanager
def portable(*, playback_only=False):
    with tempfile.TemporaryDirectory(prefix='VVU3 QA ',dir=ROOT/'.tools/temp',ignore_cleanup_errors=True) as name:
        folder=Path(name);(folder/'portable.flag').write_text('Regression fixture');(folder/'data').mkdir()
        shutil.copy2(EXE,folder/'vvu3.exe')
        if playback_only:
            # A source checkout can test live tuning without bundling speech engines or models.
            shutil.copy2(LIBRARIES/'libmpv-2.dll',folder/'libmpv-2.dll')
        else:
            for fn in ['vvu3-ai-engine.exe','libmpv-2.dll','test-greeting.wav']:
                shutil.copy2(RELEASE/fn,folder/fn)
            shutil.copytree(LIBRARIES/'whisper',folder/'whisper')
            shutil.copytree(LIBRARIES/'sherpa',folder/'sherpa')
        yield folder

def invoke(page,cmd,**args):
    return page.evaluate('([cmd,args])=>Promise.race([window.__TAURI__.core.invoke(cmd,args), new Promise((_,fail)=>setTimeout(()=>fail("command timeout"),18000))])',[cmd,args])
def wait(fn,seconds=10):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        result=fn()
        if result:return result
        time.sleep(.15)
    raise AssertionError('condition timed out')
if __name__=='__main__' and '--check' in sys.argv:
    with portable() as folder, app(folder) as page:
        status=invoke(page,'status');print(PROOF,status['portable'],status['playback']['phase'],page.evaluate("document.querySelector('#guide-open').innerText"))

class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self,*_):pass
    def reply(self,data,typ):
        self.send_response(200);self.send_header('Content-Type',typ);self.send_header('Content-Length',str(len(data)));self.end_headers()
        try:self.wfile.write(data)
        except (ConnectionResetError,BrokenPipeError,ConnectionAbortedError):pass
    def do_POST(self):
        body=self.rfile.read(int(self.headers.get('Content-Length','0')))
        if self.path=='/asr' and b'RIFF' in body:reply={'text':'Fixture words','language':'en'}
        elif self.path=='/translate':reply={'choices':[{'message':{'content':'本地译文'}}]}
        else:return self.send_error(400)
        self.server.calls.append(self.path);self.reply(json.dumps(reply).encode(),'application/json')
    def do_GET(self):
        s=self.server;u=urllib.parse.urlsplit(self.path);params=urllib.parse.parse_qs(u.query)
        if u.path=='/list.m3u':s.calls.append('playlist');return self.reply(s.playlist.encode(),'audio/x-mpegurl')
        if u.path=='/guide.xml.gz':s.calls.append('guide');return self.reply(s.xml,'application/gzip')
        if u.path=='/logo.png':s.calls.append('logo');return self.reply(png(),'image/png')
        if u.path.endswith('.ts') and Path(u.path).name in s.files:
            return self.reply(s.files[Path(u.path).name],'video/mp2t')
        if u.path.endswith('.m3u8'):
            if u.path=='/broken.m3u8':return self.send_error(404)
            seek=params.get('playseek',[''])[0]
            s.requests.append((u.path,seek,params.get('quality'),self.headers.get('X-Playback-Test')))
            if seek and seek not in s.expected:return self.send_error(400)
            kind='archive' if seek or 'from' in params else 'live'
            return self.reply(s.files[kind+'.m3u8'],'application/vnd.apple.mpegurl')
        self.send_error(404)
def stamp(ts):return datetime.fromtimestamp(ts,timezone(timedelta(hours=8))).strftime('%Y%m%d%H%M%S')
def seek(start,end):return stamp(start)+'-'+stamp(end)
@contextmanager
def station(folder, *, speech=False):
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Fixture);server.daemon_threads=True
    base=server.base='http://127.0.0.1:'+str(server.server_port);server.requests=[];server.calls=[];server.expected=set()
    hls=folder/'fixture';hls.mkdir()
    audio=['-stream_loop','-1','-i',str(ROOT/'runtime/test-greeting.wav')] if speech else ['-f','lavfi','-i','anullsrc=r=16000:cl=mono']
    for name,dims in [('live','320x180'),('archive','480x270')]:
        subprocess.run(['ffmpeg','-nostdin','-hide_banner','-loglevel','error','-f','lavfi','-i','testsrc2=size='+dims+':rate=15',*audio,'-t','36','-c:v','libx264','-preset','ultrafast','-g','30','-keyint_min','30','-sc_threshold','0','-c:a','aac','-f','hls','-hls_time','2','-hls_list_size','0',name+'.m3u8'],cwd=hls,check=True,timeout=30)
    server.files={f.name:f.read_bytes() for f in hls.iterdir()}
    server.playlist=f'''#EXTM3U url-tvg="{base}/guide.xml.gz"
#EXTINF:-1 tvg-id="news" group-title="甲组",新闻甲
{base}/PLTV/first.m3u8?quality=hd
#EXTINF:-1 tvg-id="news" group-title="甲组",新闻甲
{base}/PLTV/second.m3u8?quality=hd
#EXTINF:-1 tvg-id="manual" group-title="乙组",手动乙
{base}/PLTV/manual.m3u8?quality=hd
#EXTINF:-1 tvg-id="none" catchup="none" group-title="乙组",直播丙
{base}/PLTV/none.m3u8
#EXTINF:-1 group-title="乙组" catchup="append" catchup-days="3" catchup-source="?from={{utc}}&amp;to={{utcend}}",模板丁
{base}/template.m3u8
#EXTINF:-1 group-title="故障",故障戊
{base}/broken.m3u8'''.replace('&amp;','&')
    clock=server.clock=int(time.time());fmt=lambda t:datetime.fromtimestamp(t,timezone.utc).strftime('%Y%m%d%H%M%S +0000')
    intervals=[(clock-604800-100,clock-604800+900,'过期'),(clock-604800+600,clock-604800+2400,'第七天'),(clock-86400,clock-84600,'昨日新闻'),(clock-1800,clock+1800,'当前新闻'),(clock+2000,clock+2800,'未来')]
    rows=''.join(f'<programme channel="news" start="{fmt(a)}" stop="{fmt(b)}"><title>{c}</title></programme>' for a,b,c in intervals)
    server.xml=gzip.compress(f'<tv><channel id="news"><display-name>新闻甲</display-name><icon src="{base}/logo.png"/></channel>{rows}</tv>'.encode())
    server.expected.update(seek(a,b) for a,b,c in intervals[1:3]);server.intervals=intervals
    thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
    try:yield server
    finally:server.shutdown();server.server_close();thread.join()

rows=[]
CASE_FILE=OUT/'desktop.json'
def case(group,subject,steps,expect,check,kind='桌面实测'):
    try:
        detail=check();assert detail is not False,'断言未满足';outcome='通过';detail=detail if isinstance(detail,str) else '断言全部通过'
    except Exception as e:
        import traceback
        outcome='失败';detail=f'{type(e).__name__} / L{traceback.extract_tb(e.__traceback__)[-1].lineno}：{str(e)[:100]}'
    row=dict(module=group,name=subject,steps=steps,expected=expect,actual=detail,status=outcome,kind=kind)
    rows.append(row);print(outcome,subject,detail,flush=True)
    CASE_FILE.write_text(json.dumps({'sha256':PROOF,'cases':rows},ensure_ascii=False,indent=2),encoding='utf8')

def expect_error(fn,part):
    try:fn()
    except ValueError as e:
        assert part in str(e),str(e);return '已拒绝：'+str(e)
    raise AssertionError('未拒绝')
def regression():
    with portable() as folder, station(folder) as s:
        base=s.base;profile=dict(name='QA直播源',kind='url',url=base+'/list.m3u',logos=True,subtitles=True,catchup_days=7,extra='X-Playback-Test: regression',update_on_open=True)
        with app(folder) as page:
            js=page.evaluate
            def call(cmd,**kw):return invoke(page,cmd,**kw)
            def status():return call('status')
            def player():return status()['playback']
            def cat():return call('get_catalog')['channels']
            def source():return call('list_sources')['selected']
            def control(action,value=0):return call('control',session=status()['session'],action=action,value=value)
            def click(id):js('id=>{document.getElementById(id).click()}',id)
            def txt(id):return js('id=>document.getElementById(id).textContent',id)
            def picture(width):
                p=wait(lambda:(p if (p:=player())['phase']=='playing' and p['width']==width and p['position']>.45 else None),13)
                return f"{int(p['width'])}×{int(p['height'])}，进度 {p['position']:.2f} 秒"
            def newsource():
                assert call('save_source',profile=profile)==5
                js('Promise.all([loadCatalog(),loadSources()])');assert cat()[0]['routes']==2
            case('启动与数据','便携版首次启动','空白便携目录启动，读取播放状态与目录','内核可用、便携标志为真且初始无频道',lambda:status()['portable'] and player()['phase']=='idle' and not cat() and not status()['initialError'])
            case('直播源','订阅与多线路合并','保存有 6 条线路的本地 M3U 订阅','得到 5 台；同组同名的新闻甲有 2 条线路',newsource)
            ids=[c['id'] for c in cat()];primary=source();a,b,c,d,e=ids
            def guide(id=a):return call('get_guide',id=id)
            def epg():
                assert call('refresh_guide')==5
                g=guide();assert g['matched'] and len(g['programmes'])==5 and cat()[0]['now']=='当前新闻'
                assert [p['replay'] for p in g['programmes']]==[False,True,True,False,False]
                js('loadCatalog()');return '5 条；过期 1、可回看 2、直播 1、未来 1'
            case('节目单','XML.GZ 解析与节目状态','更新压缩节目单并按频道 ID 匹配 5 种时段','只有两条有效历史节目可回看；当前节目匹配',epg)
            case('节目单','节目单图标','请求 XMLTV 提供的 PNG 台标','返回 PNG 图片且服务端收到请求',lambda:call('channel_logo',id=a).startswith('data:image/png') and 'logo' in s.calls)
            case('七天回看','来源能力分级','查询自动、禁用、模板、无规则四个频道','可回看天数分别为 7、0、3、0',lambda:[guide(i)['replayDays'] for i in [a,c,d,e]]==[7,0,3,0])
            def filters():
                js("$('search').value='新闻';filterChannels()")
                assert js('filtered.length')==1
                js("$('search').value='';$('group').value='乙组';filterChannels()")
                assert js('filtered.length')==3
                js("$('group').value='';filterChannels()")
            case('频道库','搜索及分组筛选','搜索新闻，再筛选乙组，最后恢复','分别显示 1 台和 3 台',filters)
            def star():
                js("document.querySelector('.star').click()")
                wait(lambda:cat()[0]['favorite']);click('star-filter');assert js('filtered.length')==1;click('all-filter');assert js('filtered.length')==5
            case('频道库','收藏与全部切换','收藏第一台，切换收藏和全部标签','先显示 1 台，再恢复 5 台',star)
            def live():
                js('play(channels[0],1)');detail=picture(320);assert s.requests[-1][0]=='/PLTV/second.m3u8';return detail
            case('播放控制','第二线路直播','打开新闻甲的第二条线路，查看原生播放状态','请求第二线路，直播画面 320×180 且进度推进',live)
            def history():
                js('openGuide()');assert js("$('guide-days').children.length") == 8
                js("$('guide-days').lastChild.click()")
                wait(lambda:js("[...document.querySelectorAll('.programme')].some(x=>x.innerText.includes('第七天'))"))
                js("[...document.querySelectorAll('.programme')].find(x=>x.innerText.includes('第七天')).querySelector('button').click()")
                wait(lambda:js("!$('guide-panel').hidden"));detail=picture(480)
                assert s.requests[-1]==('/PLTV/second.m3u8',seek(*s.intervals[1][:2]),['hd'],'regression'),s.requests[-1]
                assert not js("$('return-live').hidden") and '第七天' in txt('now-title')
                return '距启动约 167 小时 50 分钟；第二线路、起止时间、原参数和请求头匹配；'+detail
            case('七天回看','最早日期点播与实际解码','打开节目单，点击最早日期中的“第七天”节目','8 个自然日期；第二线路携正确 playseek 和请求头，解码出独立的 480×270 历史流',history)
            def reconnect():
                n=len(s.requests);click('reconnect');wait(lambda:len(s.requests)>n);assert s.requests[-1]==s.requests[n-1] and s.requests[-1][1];return picture(480)
            case('七天回看','重连保留回看时段','回看中点击重新连接','请求线路和时间完全一致，仍解码历史流',reconnect)
            def back():
                n=len(s.requests)
                click('return-live')
                wait(lambda:len(s.requests)>n)
                # The media request can reach the fixture before the async tune
                # has saved the selection and updated the button in the WebView.
                wait(lambda:js("!pendingTune && !activeReplay && $('return-live').hidden"))
                assert s.requests[-1][:2]==('/PLTV/second.m3u8','')
                return picture(320)
            case('七天回看','返回直播','点击返回直播，检查服务请求和画面','恢复第二线路，去除 playseek，解码直播画面',back)
            def manual():
                js('id=>openGuide(id)',b);assert not guide(b)['matched']
                js("$('guide-days').children[1].click()")
                wait(lambda:js("!$('replay-controls').hidden"));start=js("new Date($('guide-date').value+'T08:30:00').getTime()/1000")
                s.expected.add(seek(start,start+1800))
                js("$('replay-time').value='08:30';$('replay-duration').value='30';$('replay-tvod').checked=true")
                click('replay-start');detail=picture(480);assert s.requests[-1][0:2]==('/TVOD/manual.m3u8',seek(start,start+1800));return '昨日 08:30–09:00，TVOD；'+detail
            case('七天回看','无节目单手动 TVOD 回看','选没有节目单的频道，选昨天 08:30、30 分钟，勾选 TVOD 后播放','目标路径改为 TVOD，起止时间正确，解码历史画面',manual)
            def rejected(start,end,manual=True,id=a):return lambda:call('replay',id=id,start=start,end=end,manual=manual)
            t=s.clock
            for subject,steps,fn,reason in [('超过 168 小时','请求 7 天零 1 分钟前的时段',rejected(t-604860,t-604000),'超出'),('未来时间','请求稍后才结束的时段',rejected(t-10,t+3600),'已播出'),('单次超过 6 小时','请求 21601 秒的时段',rejected(t-22000,t-399),'最长'),('失效节目单','按节目请求一个未列出的时间区间',rejected(t-9000,t-8000,False),'节目单已变更'),('禁止回看','在显式关闭的频道发起回放',rejected(t-9000,t-8000,True,c),'没有可用'),('三天限制','模板频道请求第四天节目',rejected(t-300000,t-299000,True,d),'超出')]:
                case('七天回看',subject,steps,'后端拒绝，提示包含“'+reason+'”',lambda:expect_error(fn,reason))
            def pause():
                control('pause');wait(lambda:player()['paused']);control('pause');wait(lambda:not player()['paused'])
            case('播放控制','暂停与继续','回看播放中暂停，再继续','两次确认为暂停和继续',pause)
            def sound():
                control('volume',37);assert round(player()['volume'])==37;control('mute');control('mute');return '音量回读 37；静音与恢复命令已接受（未主观听音）'
            case('播放控制','音量与静音命令','音量设为 37，连续切换两次静音','音量值同步，命令无错误',sound)
            def jump():
                before=status();control('seek',10);wait(lambda:player()['position']>before['playback']['position']+6)
                assert status()['session']['epoch']>before['session']['epoch']
                return expect_error(lambda:call('control',session=before['session'],action='pause',value=0),'会话已更换')
            case('播放控制','跳转与旧会话保护','快进 10 秒，再用快进前会话暂停','进度前移、代次更新，旧暂停被拒',jump)
            def audio():
                call('audio_only',enabled=True);wait(lambda:status()['audioOnly']);call('audio_only',enabled=False);wait(lambda:not status()['audioOnly']);return picture(480)
            case('播放控制','只听声音与恢复','开启只听声音，读取状态，再恢复视频轨','状态切换且恢复后有画面',audio)
            def diag():
                js('poll(true)');click('diagnostics-open');content=txt('diagnostics');js("closeDialog('diagnostics-dialog')")
                assert '480 × 270' in content and 'http:' not in content and '解码' in content
            case('界面与窗口','播放诊断','打开播放诊断，核对分辨率、解码与来源信息','显示分辨率和解码状态且不展示 URL',diag)
            def full():
                try:click('fullscreen');wait(lambda:call('window_mode')['fullscreen']);wait(lambda:js("document.body.classList.contains('cinema')"))
                finally:
                    if call('window_mode')['fullscreen']:call('fullscreen')
                wait(lambda:not call('window_mode')['fullscreen'])
            case('界面与窗口','全屏与退出','点击全屏，观察沉浸模式，再退出','原生全屏、界面沉浸状态生效，退出恢复',full)
            def nextprev():
                click('next');wait(lambda:call('get_catalog')['current']==c);click('previous');wait(lambda:call('get_catalog')['current']==b);return picture(320)
            case('播放控制','上下切台','在第二台点击下一台和上一台','第三台后返回第二台，实际播放直播',nextprev)
            def four():
                for i in [a,c,d]:call('multi_add',id=i)
                wait(lambda:len([x for x in call('multi_status') if x['playback']['width']==320 and x['playback']['position']>0])==3,14)
                js('refreshMulti()');assert js("document.querySelectorAll('.video-slot').length")==4
                return expect_error(lambda:call('multi_add',id=b),'最多')
            case('多画面','四画面与上限','主画面播放中添加三个副画面，再尝试第五路','三路副画面均有画面与进度，第五路被拒绝',four)
            def focus():
                call('multi_focus',index=1);assert call('get_catalog')['current']==a;assert call('multi_status')[0]['name']=='手动乙'
                call('multi_close',index=2);assert len(call('multi_status'))==2
                js('loadCatalog()');js('poll(true)')
            case('多画面','切换主画面并关闭副画面','将第一个副画面设主，关闭第二个副画面','主副频道对换，剩余两路副画面',focus)
            def shutdown_panes():
                before=call('status')['session'];call('select_source',id=primary)
                assert len(call('multi_status'))==2 and call('status')['session']==before
                call('multi_exit');assert call('multi_status')==[]
                js('loadCatalog()');js('poll(true)');js('refreshMulti()');wait(lambda:guide()['matched'])
            case('多画面','切换来源保留画面','多画面中重新激活来源，再退出多画面','主副画面保持，显式退出才释放副画面',shutdown_panes)
            def fail():
                js('play(channels[4])');wait(lambda:player()['phase']=='failed');js('poll(true)');assert js("!$('empty-player').hidden && !$('primary-slot').classList.contains('waiting')")
                js('play(channels[0])');return picture(320)
            case('播放控制','断流报错与恢复','播放返回 404 的频道，然后切到有效频道','退出等待状态并能重新解码',fail)
            def end():
                js("action('stop')");wait(lambda:player()['phase']=='idle');assert js("!$('empty-player').hidden && $('return-live').hidden")
            case('播放控制','停止回到待播放','点击停止，检查状态和界面','内核 idle，空播放器恢复，无返回直播按钮',end)
            def settings():return call('get_settings')
            def save(**kw):call('save_settings',settings={**settings(),**kw})
            def themes():
                for theme in ['light','dark','glass']:
                    js('openSettings()')
                    js("v=>{$('setting-theme').value=v;$('settings-form').requestSubmit()}",theme)
                    wait(lambda:js("!$('settings-save').disabled && document.body.dataset.theme")==theme)
                    assert settings()['theme']==theme and not js("$('settings-dialog').open")
                js('openSettings()')
                js("document.querySelector('[aria-controls=settings-style]').click()")
                js("$('setting-subtitle_size').value=32;$('setting-subtitle_height').value=20;$('setting-subtitle_position').value='bottom';$('setting-subtitle_order').value='translation_only';$('setting-subtitle_align').value='right';updateSubtitlePreview()")
                # The preview is a miniature of the player's 720-unit canvas.
                # Verify actual rendered scale and alignment rather than a CSS literal.
                assert js("""(()=>{
                    const text=$('preview-translation'), style=getComputedStyle(text);
                    const canvas=text.closest('.subtitle-preview').getBoundingClientRect();
                    const region=text.parentElement.getBoundingClientRect();
                    return $('preview-original').hidden && text.offsetHeight>0 && style.textAlign==='right'
                        && Math.abs(parseFloat(style.fontSize)*720/canvas.height-32)<.1
                        && Math.abs(region.right-canvas.right)<1 && Math.abs((region.top+region.bottom)/2-(canvas.bottom-canvas.height*.2))<1;
                })()""")
                js("closeDialog('settings-dialog')")
            case('界面与窗口','外观保存与字幕预览','依次保存浅色、深色、玻璃；预览 32 号右对齐仅译文，中心距底部 20%','三种主题均生效；预览字号、对齐和可见性一致',themes)
            def validation():
                for key,value in [('epg_timezone_minutes',850),('subtitle_size',90),('asr_mode','xx'),('offline_model','unknown'),('ai_endpoint','http://example.invalid/')]:
                    try:save(**{key:value})
                    except ValueError:continue
                    raise AssertionError('无效设置未被拒绝：'+key)
                return '时区、字号、识别方式、模型名、非本机 HTTP 均被拒绝'
            case('设置与模型','无效设置拦截','分别提交五种越界值或无效设置','拒绝全部五种输入',validation)
            def models():
                catalog=call('model_status')
                assert len(catalog)==6 and {m['id'] for m in catalog}=={'sensevoice','tiny','tiny.en','base','base.en','small'}
                assert not any(m['ready'] for m in catalog)
                md=folder/'data/models';md.mkdir(exist_ok=True);model=md/'ggml-tiny.bin';shutil.copyfile(FIX/'ggml-tiny.bin',model)
                digest=hashlib.sha256(model.read_bytes()).hexdigest();(md/'tiny.ready').write_text(digest)
                assert [m['id'] for m in call('model_status') if m['ready']]==['tiny']
                return '6 个可选模型；放入已有模型与摘要后仅 Tiny 就绪'
            case('设置与模型','本地模型识别','空目录读取模型清单，再放入本地 Tiny 及实算摘要','识别 Tiny，其他 5 项未就绪',models)
            case('设置与模型','未知模型','请求下载不在列表中的模型','下载前即拒绝',lambda:expect_error(lambda:call('download_model',id='unsupported'),'模型'))
            def probe():
                save(asr_mode='online',asr_endpoint=base+'/asr',asr_language='en',ai_endpoint=base+'/translate',ai_model='fixture',record_captions=True,asr_key='qa-only',ai_key='qa-only')
                cfg=settings();assert cfg['asr_key_set'] and cfg['ai_key_set'] and not cfg['ai_key'] and not cfg['asr_key']
                save(subtitle_size=31,subtitle_order='above',subtitle_position='top',subtitle_color='#00ff00');assert settings()['ai_key_set']
                assert 'Fixture words' in call('test_service',kind='recognition',settings=settings())
                assert '本地译文' in call('test_service',kind='translation',settings=settings())
            case('AI 与字幕','服务探测与设置脱敏','保存回环服务及合成测试字段，再留空保存并测试识别和翻译','设置不回显敏感字段；两项连接均有预期内容',probe,'桌面＋模拟服务')
            def tx():
                call('ai_enable',enabled=True);assert status()['aiEnabled'];assert call('ai_translate',text='QA')=='本地译文'
                call('ai_enable',enabled=False);assert not status()['aiEnabled']
            case('AI 与字幕','独立进程与单独翻译','启用 AI、翻译 QA、关闭 AI','收到本地译文，启停状态准确',tx,'桌面＋模拟服务')
            def captions():
                js('play(channels[0])');picture(320);call('captions_enable',enabled=True)
                wait(lambda:call('caption_status')['translation']=='本地译文',19)
                assert call('caption_status')['original']=='Fixture words';call('captions_enable',enabled=False)
                assert not call('caption_status')['enabled'];return '真实 HLS 缓存经引擎处理；本地接口返回原文和译文，停止成功'
            case('AI 与字幕','主画面实时双语字幕','播放有音轨的 HLS，开启字幕，等到首段后停止','同时收到正确原文和译文，停用后状态复位',captions,'桌面＋模拟服务')
            def journal():
                log=call('get_journal');assert log and log[0]['channel']=='新闻甲' and log[0]['translation']=='本地译文'
                assert 'protected' in json.loads(next((folder/'data/journal').glob('*.json')).read_bytes())
                js('refreshJournal()');js("$('journal-search').value='未匹配测试';drawJournal()")
                assert js("document.querySelectorAll('.journal-row').length")==0
                js("$('journal-search').value='本地译文';drawJournal()")
                assert js("document.querySelectorAll('.journal-row').length")>=1
            case('AI 与字幕','双语记录、加密与搜索','读取记录后检索无关词和译文，检查存储外层','记录归属正确，存在保护字段，搜索结果分别为空和命中',journal,'桌面＋模拟服务')
            def change():
                call('switch_language',language='ja');assert settings()['asr_language']=='ja'
                return expect_error(lambda:call('switch_language',language='unknown'),'不支持')
            case('AI 与字幕','语言切换','切换为日语，再尝试未知语言','有效切换后配置同步，拒绝未知值',change)
            def offline():
                cfg={**settings(),'asr_mode':'offline','asr_language':'en','offline_model':'tiny','translate_subtitles':False}
                assert 'hello' in call('test_service',kind='recognition',settings=cfg).lower()
                return '桌面端通过 whisper.cpp 和 Tiny 识别出 hello'
            case('AI 与字幕','离线识别服务探测','调用本地 Tiny 模型识别项目问候样本','英文结果包含 hello',offline)
            js("action('stop')")
            def local():
                name=folder/'测试 频道.txt';name.write_text('本地组,#genre#\n本机台,'+base+'/live.m3u8',encoding='utf8')
                assert call('save_source',profile=dict(kind='file',name='本地文件',url=str(name),logos=False,subtitles=False))==1
                assert cat()[0]['group']=='本地组' and not status()['profileSubtitles'] and not cat()[0]['logo']
            case('直播源','本地文件和来源开关','用带中文空格路径的 TXT 创建来源，禁用台标和字幕','分组正确，台标和字幕权限关闭',local)
            def paste():
                assert call('save_source',profile=dict(kind='clipboard',name='粘贴',text='自选台,'+base+'/select.m3u8'))==1
                assert cat()[0]['name']=='自选台';before=source();call('delete_source',id=before)
                assert not cat() and before not in [p['id'] for p in call('list_sources')['profiles']]
            case('直播源','粘贴内容与删除来源','用合成文本调用剪贴板来源解析，再删除当前来源','得到 1 台，删除后频道为空且来源消失',paste)
            def blank():
                assert call('save_source',profile=dict(kind='blank',name='空白'))==0
                current=source();p=call('get_source',id=current);p['text']='临时台,'+base+'/temp.m3u8';assert call('save_source',profile=p)==1
                call('clear_channels');assert not cat();assert call('save_source',profile=p)==0
                call('select_source',id=primary);assert len(cat())==5 and cat()[0]['favorite']
            case('直播源','空白编辑、清空和来源隔离','创建空白来源，编辑后清空并刷新，切回原源','清空的频道未恢复，原源 5 台和收藏保留',blank)
            def refresh():
                target=cat()[-1]['id'];call('delete_channel',id=target);assert call('refresh_source',id=primary)==4
                assert cat()[0]['favorite'] and not any(ch['id']==target for ch in cat())
            case('频道库','删除与刷新保留','删除最后一台，重新读取订阅','剩 4 台，收藏保留，已删除频道不回流',refresh)
            def invalid():
                before=cat()
                try:call('save_source',profile=dict(kind='url',url=base+'/missing'))
                except ValueError:assert cat()==before and source()==primary;return
                raise AssertionError('404 未拦截')
            case('直播源','订阅失败保护','新增返回 404 的订阅','添加失败且原频道库、当前来源不变',invalid)
            before=s.calls.count('playlist')
        with app(folder) as page:
            def restart():
                wait(lambda:s.calls.count('playlist')>before);wait(lambda:len(cat())==4)
                assert source()==primary and cat()[0]['favorite'] and settings()['asr_language']=='ja'
                return '重启触发更新，4 台及第一台收藏、语言设置均保留'
            case('启动与数据','重启与打开时强制更新','原进程退出后重启同一测试目录，监控服务请求','重新拉取来源，删除、收藏和偏好保留',restart)
            def imported():
                assert call('import_text',text='文本测试,'+base+'/media.m3u8')==1 and cat()[0]['name']=='文本测试'
                assert call('import_url',url=base+'/list.m3u')==5
            case('直播源','文本与 URL 导入命令','原生直接导入一行文本，再导入测试订阅','得到 1 台再得到 5 台',imported)
    print('Desktop cases:',len(rows),'Failures:',sum(r['status']!='通过' for r in rows))
    if any(r['status']!='通过' for r in rows):raise SystemExit(1)
if __name__=='__main__' and '--check' not in sys.argv:regression()
