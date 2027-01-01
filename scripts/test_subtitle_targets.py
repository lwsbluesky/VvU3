"""Language routing and percentage layout in the real, isolated Windows app."""
import json
import subprocess
import threading
import time
from regression_desktop import Fixture, app, invoke, portable, station, wait


class Service(Fixture):
    def do_GET(self):
        if self.path in self.server.media:
            return self.reply(self.server.media[self.path], 'video/x-matroska')
        super().do_GET()

    def do_POST(self):
        data = self.rfile.read(int(self.headers['Content-Length']))
        self.server.calls.append(self.path)
        if self.path == '/asr':
            assert b'RIFF' in data
            result = {'text': 'Bonjour tout le monde', 'language': 'fr'}
        else:
            assert self.path == '/translate' and b'RIFF' not in data
            messages = json.loads(data)['messages']
            self.server.prompts.append(messages[0]['content'])
            self.server.allow_translation.wait(4)
            result = {'choices': [{'message': {'content': self.server.answer}}]}
        self.reply(json.dumps(result).encode(), 'application/json')


def run():
    with portable() as folder, station(folder, speech=True) as server:
        server.RequestHandlerClass = Service
        server.media, server.prompts = {}, []
        server.answer = 'Hello everyone'
        server.allow_translation = threading.Event()
        server.allow_translation.set()
        (folder/'intro.srt').write_text('1\n00:00:00,100 --> 00:00:17,500\nBonjour tout le monde\n', encoding='utf8')
        for name, language in [('foreign', 'fra'), ('same', 'eng')]:
            file = name+'.mkv'
            subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
                            'color=size=320x180:rate=15:duration=19', '-f', 'lavfi', '-i',
                            'anullsrc=r=16000:cl=mono', '-i', 'intro.srt', '-t', '19',
                            '-map', '0:v', '-map', '1:a', '-map', '2:s', '-metadata:s:a:0',
                            'language='+language, '-c:v', 'libx264', '-c:a', 'aac', '-c:s', 'srt', file],
                           cwd=folder, check=True, timeout=20)
            server.media['/'+file]=(folder/file).read_bytes()
        server.playlist = '#EXTM3U\n'+''.join(
            f'#EXTINF:-1,{name}\n{server.base}/{file}\n' for name,file in [
                ('CCTV-1 综合','live.m3u8'),('BBC News','foreign.mkv'),('法语频道','same.mkv'),
                ('Test','unlabelled.m3u8'),('CNN','news.m3u8')])
        with app(folder) as page:
            js = page.evaluate
            def cmd(name, **kw): return invoke(page, name, **kw)
            def view(): return cmd('caption_status')
            def save(**kw): cmd('save_settings', settings={**cmd('get_settings'), **kw})
            def play(name):
                js('name=>play(channels.find(c=>c.name===name))', name)
                wait(lambda: js("lastStatus?.session.generation===session.generation && lastStatus.playback.phase==='playing' && !captionStarting") and view()['enabled'], 15)
            wait(lambda:js("!document.body.classList.contains('booting')"))
            cmd('save_source',profile=dict(kind='url',name='QA',url=server.base+'/list.m3u',subtitles=True))
            js('Promise.all([loadCatalog(),loadSources()])')
            js('openSettings()')
            js("document.querySelector('[aria-controls=settings-translation]').click()")
            assert js("$('setting-target_language').value==='auto' && $('setting-skip_target_language').disabled")
            js('''base=>{
                const input=(key,value)=>{const el=$('setting-'+key);el.value=value;el.dispatchEvent(new Event('input'));el.dispatchEvent(new Event('change'));};
                input('target_language','zh');$('setting-skip_target_language').click();
                input('subtitle_height',40);input('subtitle_width',60);
                input('subtitle_original_font','Arial');input('subtitle_font','Microsoft YaHei');
                input('subtitle_original_size',21);input('subtitle_size',42);
                input('subtitle_original_color','#ff0000');input('subtitle_color','#00ff00');
                input('ai_endpoint',base+'/translate');input('ai_model','fixture');
            }''',server.base)
            js("document.querySelector('[aria-controls=settings-style]').click()")
            dims=js('''(()=>{const r=$('preview-region'),p=r.parentElement.getBoundingClientRect(),b=r.getBoundingClientRect();return [b.width/p.width,(b.top+b.height/2-p.top)/p.height,(b.left-p.left)/p.width]})()''')
            assert all(abs(a-b)<.002 for a,b in zip(dims,[.6,.6,.2])),dims
            assert js('''(()=>{
                const a=getComputedStyle($('preview-original')),b=getComputedStyle($('preview-translation'));
                return a.fontFamily.includes('Arial') && b.fontFamily.includes('Microsoft YaHei')
                    && Math.abs(parseFloat(a.fontSize)*2-parseFloat(b.fontSize))<.1
                    && a.color==='rgb(255, 0, 0)' && b.color==='rgb(0, 255, 0)';
            })()''')
            js("$('settings-save').click()")
            wait(lambda:js("!$('settings-dialog').open"))
            settings=cmd('get_settings')
            assert settings['target_language']=='zh' and settings['skip_target_language']
            assert settings['subtitle_width']==60 and settings['subtitle_height']==40
            styles = dict(subtitle_original_font='Arial', subtitle_font='Microsoft YaHei',
                          subtitle_original_size=21, subtitle_size=42,
                          subtitle_original_color='#ff0000', subtitle_color='#00ff00')
            assert styles.items() <= settings.items()
            for bad in [dict(subtitle_width=0),dict(subtitle_height=101),dict(target_language='unlisted'),
                        dict(subtitle_original_size=11),dict(subtitle_font=r'Arial\fs10'),
                        dict(subtitle_original_font='bad}'),dict(subtitle_original_color='red')]:
                try: save(**bad)
                except ValueError: pass
                else: raise AssertionError('accepted out-of-range caption settings')
            print('PASS target switch, 40% from bottom, 60% width preview, save, range validation', flush=True)
            # No speech model exists in this installation. A matched station must
            # not try to acquire it, capture audio, or open the setup dialog.
            play('CCTV-1 综合')
            assert view()['source']=='skipped' and '频道名称' in view()['status']
            assert not (folder/'data/caption-cache').exists()
            assert not server.prompts and not js("$('settings-dialog').open")
            save(target_language='en')
            play('法语频道')
            wait(lambda:view()['original']=='Bonjour tout le monde')
            time.sleep(.6)
            assert view()['source']=='native' and not view()['translation'] and not server.prompts
            play('BBC News')
            wait(lambda:view()['translation']=='Hello everyone')
            assert len(server.prompts)==1 and 'into English only' in server.prompts[0]
            print('PASS no model or capture for same-language station; track overrides name; native text preserved; fixed target used', flush=True)
            before = cmd('status')
            js('toggleFullscreen()')
            wait(lambda:js("cinema && $('view-subtitles').offsetWidth>0"))
            js("$('view-subtitles').click()")
            wait(lambda:js("$('settings-dialog').open"))
            assert js("""$('settings-nav').hidden && $('settings-style').offsetWidth>0 &&
                [...document.querySelectorAll('#settings-form input,#settings-form select')]
                .filter(e=>e.offsetWidth).every(e=>e.id.startsWith('setting-subtitle_')) &&
                !$('settings-sources').offsetWidth && !$('setting-theme').offsetWidth""")
            js("""$('setting-subtitle_align').value='right';$('setting-subtitle_order').value='translation_only';
                $('setting-subtitle_position').value='top';$('settings-save').click()""")
            wait(lambda:js("!$('settings-dialog').open && cinema"))
            after = cmd('status')
            assert before['session']==after['session'] and before['captionRevision']==after['captionRevision']
            assert after['captions']['sequence']==before['captions']['sequence']
            assert not after['captions']['original'] and after['captions']['translation']=='Hello everyone'
            assert cmd('get_settings')['subtitle_position']=='top' and len(server.prompts)==1
            js('toggleFullscreen()')
            wait(lambda:js('!cinema'))
            js("openSettings()")
            assert js("!$('settings-nav').hidden && $('settings-playback').offsetWidth>0")
            js("""document.querySelector('[aria-controls=settings-style]').click();
                $('setting-subtitle_order').value='above';$('settings-save').click()""")
            wait(lambda:js("!$('settings-dialog').open"))
            assert view()['original']=='Bonjour tout le monde' and view()['translation']=='Hello everyone'
            assert len(server.prompts)==1 and cmd('status')['captionRevision']==before['captionRevision']
            print('PASS fullscreen style-only save and normal settings restore the same translated cue without a new request',flush=True)
            server.allow_translation.clear()
            save(record_captions=True)
            play('BBC News')
            wait(lambda: len(server.prompts)==2 and view()['original']=='Bonjour tout le monde')
            save(subtitle_order='translation_only')
            assert view()['status']=='正在翻译…' and len(server.prompts)==2
            js('poll(true)')
            assert not view()['original'] and not view()['translation']
            assert js("![$('caption-summary'),$('caption-detail')].some(e=>e.textContent.includes('Bonjour'))")
            server.allow_translation.set()
            wait(lambda:view()['translation']=='Hello everyone')
            assert len(server.prompts)==2 and not view()['original'] and cmd('get_journal')[0]['original']=='Bonjour tout le monde'
            server.answer = 'Bonjour tout le monde'
            save(subtitle_align='left')
            assert view()['translation']=='Hello everyone' and len(server.prompts)==2
            play('BBC News')
            wait(lambda:view()['translation_error'])
            assert not view()['original'] and not view()['translation']
            assert '保留原文' not in view()['status']
            server.answer = 'Hello everyone'
            print('PASS translation-only waits without exposing native text, accepts a late reply, preserves the journal and hides failed translations', flush=True)
            save(asr_mode='online', asr_endpoint=server.base+'/asr', asr_model='fixture')
            play('CNN')
            assert view()['source']=='skipped'
            time.sleep(4.6)
            assert '/asr' not in server.calls
            play('Test')
            wait(lambda:view()['translation']=='Hello everyone',14)
            assert '/asr' in server.calls and not view()['original']
            save(target_language='fr')
            wait(lambda:view()['source']=='skipped',14)
            count=len(server.calls); time.sleep(4.6)
            assert count==len(server.calls) and not view()['translation']
            save(skip_target_language=False,target_language='en')
            wait(lambda:view()['translation']=='Hello everyone',14)
            print('PASS online skip, other station resumes, detected target stops further requests, setting change resumes',flush=True)
            js("action('stop')")
        with app(folder) as page:
            saved=invoke(page,'get_settings')
            assert styles.items() <= saved.items() and saved['subtitle_order']=='translation_only'
            assert saved['subtitle_height']==40 and saved['subtitle_width']==60 and saved['target_language']=='en'
            print('PASS choices restored on restart',flush=True)


if __name__ == '__main__':
    run()
