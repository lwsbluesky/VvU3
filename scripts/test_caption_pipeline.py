"""Real release WebView: timestamped native cues, slow replies and ASR recovery.
Only a disposable portable directory and synthetic local media are used.
"""
import json
import subprocess
import time
from regression_desktop import Fixture, PROOF, app, invoke, portable, station, wait


class Services(Fixture):
    def do_GET(self):
        if self.path == '/native.mkv':
            return self.reply(self.server.mkv, 'video/x-matroska')
        super().do_GET()

    def do_POST(self):
        s = self.server
        data = self.rfile.read(int(self.headers['Content-Length']))
        if self.path == '/asr':
            assert b'RIFF' in data
            s.audio += 1
            if s.audio == 1:
                time.sleep(10)
                try:
                    return self.reply(b'{"text":"cancelled"}', 'application/json')
                except (ConnectionResetError, BrokenPipeError, ConnectionAbortedError):
                    return  # correct cancellation closed this in-flight request
            if s.audio <= 4:
                return self.send_error(503)
            if s.audio == 5:
                return self.reply(b'{"text":"That..."}', 'application/json')
            return self.reply(b'{"text":"recovered"}', 'application/json')
        assert self.path == '/translate' and 'application/json' in self.headers['Content-Type']
        assert b'RIFF' not in data and b'audio_path' not in data
        original = json.loads(data)['messages'][-1]['content']
        s.text.append(original)
        if original == 'First cue':
            time.sleep(7.5)
        if original == 'recovered':
            s.translation_start = time.monotonic()
            time.sleep(.9)
        translated={'First cue':'第一句','Second cue':'第二句','早上好':'Good morning!','recovered':'已恢复'}[original]
        direction='into English only' if original=='早上好' else 'into Simplified Chinese'
        assert direction in json.loads(data)['messages'][0]['content']
        try:
            self.reply(json.dumps({'choices':[{'message':{'content':translated}}]}).encode(), 'application/json')
        except (ConnectionResetError, BrokenPipeError, ConnectionAbortedError):
            if original != 'First cue': raise  # expired native cue was cancelled


def run():
    print('release', PROOF, flush=True)
    with portable() as folder, station(folder) as server:
        server.RequestHandlerClass = Services
        server.audio = 0
        server.text = []
        (folder/'test.srt').write_text('1\n00:00:00,300 --> 00:00:03,000\nFirst cue\n\n'
                                       '2\n00:00:03,200 --> 00:00:08,000\nSecond cue\n\n'
                                       '3\n00:00:09,000 --> 00:00:18,000\n早上好\n', encoding='utf8')
        subprocess.run(['ffmpeg','-nostdin','-loglevel','error','-f','lavfi','-i','color=size=320x180:rate=15:duration=20',
                        '-f','lavfi','-i','anullsrc=r=16000:cl=mono','-i','test.srt','-t','20','-map','0:v','-map','1:a',
                        '-map','2:s','-c:v','libx264','-c:a','aac','-c:s','srt','native.mkv'],cwd=folder,check=True,timeout=20)
        server.mkv = (folder/'native.mkv').read_bytes()
        server.playlist = f'#EXTM3U\n#EXTINF:-1,Native\n{server.base}/native.mkv\n#EXTINF:-1,Audio\n{server.base}/live.m3u8'
        with app(folder) as page:
            js=page.evaluate
            def cmd(name, **kw): return invoke(page,name,**kw)
            def view(): return cmd('caption_status')
            def toggle(on):
                js("$('captions-toggle').click()")
                wait(lambda:view()['enabled']==on and not js('captionStarting'),4)
            def play(name):
                js('name=>play(channels.find(c=>c.name===name))',name)
                wait(lambda:js("lastStatus?.playback.phase==='playing' && lastStatus.playback.position>.2 && lastStatus.session.generation===session.generation"),14)
            wait(lambda:js("!document.body.classList.contains('booting')"))
            cmd('save_source',profile=dict(kind='url',name='QA',url=server.base+'/list.m3u',subtitles=True))
            cfg=cmd('get_settings')
            assert cfg['asr_mode']=='offline'
            cfg.update(ai_endpoint=server.base+'/translate',ai_model='fixture',translate_subtitles=True,record_captions=True)
            cmd('save_settings',settings=cfg)
            js('Promise.all([loadCatalog(),loadSources()])')
            wait(lambda:js('channels.length===2'))
            play('Native');wait(lambda:view()['enabled'] and not js('captionStarting'))
            assert view()['source']=='native'
            wait(lambda:view()['original']=='First cue',3)
            assert not view()['translation']
            wait(lambda:view()['original']=='Second cue',5)
            # The old translation is still sleeping. It cannot block this one.
            until=time.monotonic()+1.5
            while view()['translation']!='第二句':
                assert view()['translation']!='第一句' and time.monotonic()<until
                time.sleep(.035)
            assert server.text==['First cue','Second cue'] and not server.audio
            assert not (folder/'data/caption-cache').exists()
            wait(lambda:not view()['original'],5)
            assert not view()['translation']
            wait(lambda:view()['original']=='早上好',3)
            print('PASS native without ASR/model; delayed first reply discarded; timed gap clear; one text request per cue',flush=True)
            toggle(False);toggle(True)
            wait(lambda:view()['translation']=='Good morning!')
            cfg.update(asr_mode='online',asr_endpoint=server.base+'/asr',asr_model='fixture',language_action='off')
            cmd('save_settings',settings=cfg)
            wait(lambda:view()['source']=='native' and view()['original']=='早上好')
            assert not server.audio
            toggle(False)
            print('PASS Chinese to English, native priority even with ASR configured; stop/reopen and live settings refresh',flush=True)
            play('Audio');wait(lambda:view()['enabled'] and not js('captionStarting'))
            wait(lambda:server.audio==1,11)
            start=time.monotonic();toggle(False);toggle(True)
            assert time.monotonic()-start<3
            print('PASS cancel in-flight ASR and reopen immediately',flush=True)
            deadline=time.monotonic()+35
            first_original=None
            while view()['translation']!='已恢复':
                v=view()
                assert v['enabled'] and v['original'] not in ('cancelled','That...')
                assert time.monotonic()<deadline, (v['status'],server.audio)
                if v['original']=='recovered' and first_original is None:
                    assert not v['translation']
                    first_original=time.monotonic()
                time.sleep(.1)
            assert first_original is not None and first_original-server.translation_start < .5
            assert server.audio==6 and 'cancelled' not in server.text and 'That...' not in server.text
            assert cmd('get_journal')[0]['translation']=='已恢复'
            toggle(False)
            wait(lambda:not any((folder/'data/caption-cache').glob('*')))
            print('PASS three recognition errors, isolated That suppressed, automatic recovery, journal and cleanup',flush=True)


if __name__=='__main__':
    run()
