"""Native / local / native handoff on one synthetic, non-seekable feed."""
import hashlib
import shutil
import subprocess
import time
from regression_desktop import FIX, PROOF, ROOT, app, invoke, portable, station, wait
from test_caption_pipeline import Services


def run():
    print('release', PROOF, flush=True)
    with portable() as folder, station(folder) as server:
        server.RequestHandlerClass = Services
        server.audio, server.text = 0, []
        (folder/'switch.srt').write_text('1\n00:00:00,200 --> 00:00:04,000\nIntro\n\n'
                                         '2\n00:00:34,000 --> 00:00:41,000\nBack\n', encoding='utf8')
        subprocess.run(['ffmpeg','-nostdin','-loglevel','error','-f','lavfi','-i','color=size=320x180:rate=15:duration=43',
                        '-stream_loop','-1','-i',str(ROOT/'runtime/test-greeting.wav'),'-i','switch.srt','-t','43',
                        '-map','0:v','-map','1:a','-map','2:s','-c:v','libx264','-g','30','-c:a','aac','-c:s','srt',
                        'switch.mkv'],cwd=folder,check=True,timeout=20)
        server.mkv=(folder/'switch.mkv').read_bytes()
        server.playlist=f'#EXTM3U\n#EXTINF:-1,Switch\n{server.base}/native.mkv'
        md=folder/'data/models';md.mkdir(exist_ok=True)
        model=md/'ggml-tiny.bin';shutil.copyfile(FIX/'ggml-tiny.bin',model)
        (md/'tiny.ready').write_text(hashlib.sha256(model.read_bytes()).hexdigest())
        with app(folder) as page:
            js=page.evaluate
            def cmd(name,**kw): return invoke(page,name,**kw)
            def view(): return cmd('caption_status')
            wait(lambda:js("!document.body.classList.contains('booting')"))
            cmd('save_source',profile=dict(kind='url',name='QA',url=server.base+'/list.m3u',subtitles=True))
            cfg=cmd('get_settings')
            cfg.update(asr_mode='offline',asr_language='en',language_action='off',offline_model='tiny',
                       translate_subtitles=False,ai_endpoint=server.base+'/translate',ai_model='fixture')
            cmd('save_settings',settings=cfg)
            js('Promise.all([loadCatalog(),loadSources()])')
            wait(lambda:js('channels.length===1'))
            js('play(channels[0])')
            wait(lambda:js("lastStatus?.playback.phase==='playing' && lastStatus.playback.position>.15"),12)
            js("$('captions-toggle').click()")
            wait(lambda:view()['original']=='Intro',4)
            key=cmd('status')['session']
            js("action('pause')")
            wait(lambda:cmd('status')['playback']['paused'])
            time.sleep(1.5)
            assert view()['enabled'] and view()['original']=='Intro'
            js("action('pause')")
            print('PASS pause/resume with native cue',flush=True)
            wait(lambda:view()['source']=='offline',20)
            for _ in range(32):
                v=cmd('status');c=v['captions']
                print('local',round(v['playback']['position'],2),c['status'],c['sequence'],c['source'],flush=True)
                if c['source']=='offline' and c['original']:break
                time.sleep(.5)
            else:raise AssertionError('no local result in text gap')
            print('PASS silent text track -> local speech',flush=True)
            wait(lambda:view()['source']=='native' and view()['original']=='Back',19)
            time.sleep(1.2)
            assert view()['original']=='Back' and view()['translation']=='' and cmd('status')['session']==key
            assert not server.text and not server.audio
            assert js("$('caption-source').textContent==='原生字幕'")
            js("action('stop')")
            wait(lambda:not view()['enabled'])
            wait(lambda:not any((folder/'data/caption-cache').glob('*')))
            print('PASS native resumes, no stale ASR, no service calls, explicit playback stop',flush=True)


if __name__=='__main__':
    run()
