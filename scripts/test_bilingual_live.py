"""Local SAPI -> AAC/HLS -> release app -> real Tiny -> translation direction.
The translation endpoint is a stub: this checks routing and display, not fluency.
"""
import hashlib
import json
import shutil
import subprocess
import threading
import time
from benchmark_bilingual import synthesize
from regression_desktop import FIX, Fixture, app, invoke, portable, station, wait

class Speech(Fixture):
    def do_GET(self):
        if self.path in ('/en.m3u8','/zh.m3u8'):
            return self.reply(self.server.files[self.path[1:]],'application/vnd.apple.mpegurl')
        return super().do_GET()
    def do_POST(self):
        assert self.path=='/translate'
        data=self.rfile.read(int(self.headers['Content-Length']))
        assert b'RIFF' not in data and b'audio_path' not in data
        messages=json.loads(data)['messages']
        target='en' if 'into English only' in messages[0]['content'] else 'zh'
        self.server.received.append((messages[-1]['content'],target,len(messages)))
        self.server.allow_translation.wait(4)
        self.reply(json.dumps({'choices':[{'message':{'content':'English result' if target=='en' else '中文译文'}}]}).encode(),'application/json')

def run():
    with portable() as folder, station(folder) as server:
        server.RequestHandlerClass=Speech;server.received=[]
        server.allow_translation=threading.Event()
        md=folder/'data/models';md.mkdir(exist_ok=True);model=md/'ggml-tiny.bin'
        shutil.copyfile(FIX/model.name,model)
        (md/'tiny.ready').write_text(hashlib.sha256(model.read_bytes()).hexdigest())
        for lang in ('en','zh'):
            sample=synthesize(folder,lang)
            subprocess.run(['ffmpeg','-nostdin','-loglevel','error','-f','lavfi','-i','color=size=320x180:rate=15',
                '-i',str(sample),'-af','adelay=600,apad','-t','17','-c:v','libx264','-preset','ultrafast','-g','30',
                '-c:a','aac','-f','hls','-hls_time','2','-hls_list_size','0',lang+'.m3u8'],cwd=folder,check=True,timeout=20)
        server.files.update({p.name:p.read_bytes() for p in folder.iterdir() if p.suffix in ('.ts','.m3u8')})
        server.playlist='\n'.join(f'{lang},{server.base}/{lang}.m3u8' for lang in ('en','zh'))
        with app(folder) as page:
            cmd=lambda name,**kw:invoke(page,name,**kw)
            js=page.evaluate
            wait(lambda:js("!document.body.classList.contains('booting')"))
            cmd('save_source',profile=dict(kind='url',url=server.base+'/list.m3u',name='Local test',subtitles=True))
            js('loadCatalog()');js("action('mute')")
            for lang,words,expected in [('en',('morning','weather','train','station','help'),'中文译文'),('zh',('早上好','天气','火车','分钟','感谢'),'English result')]:
                cfg=cmd('get_settings');cfg.update(asr_mode='offline',offline_model='tiny',asr_language=lang+'-'+('CN' if lang=='zh' else 'US'),
                    ai_endpoint=server.base+'/translate',ai_model='fixture',translate_subtitles=True)
                cmd('save_settings',settings=cfg);assert cmd('get_settings')['asr_language']==lang
                server.allow_translation.clear()
                js('lang=>play(channels.find(c=>c.name===lang))',lang)
                wait(lambda:cmd('status')['playback']['phase']=='playing')
                start=time.monotonic();wait(lambda:cmd('caption_status')['enabled']);seen={};errors=[]
                # The original should follow the voice after 600 ms of silence,
                # even though the translator has not returned the first pair.
                while True:
                    data=cmd('status')
                    if data['captions']['original']:
                        break
                    assert time.monotonic()-start<5, data['captions']['status']
                    time.sleep(.025)
                cue=data['captions']
                position=data['playback']['position']
                print(lang,'first original: start',cue['media_start'],'seen at',position,flush=True)
                assert not cue['translation'] and .50 <= cue['media_start'] <= position
                assert position - cue['media_start'] < .50
                server.allow_translation.set()
                while time.monotonic()-start<14:
                    v=cmd('caption_status')
                    if v['translation'] and v['sequence'] not in seen:
                        seen[v['sequence']]=v['original']
                        if v['translation']!=expected:errors.append(v['sequence'])
                        print(lang,round(time.monotonic()-start,2),v['sequence'],len(v['original']),flush=True)
                    if len(seen)>=6:break
                    time.sleep(.065)
                js('setCaptions(false)')
                text=''.join(seen.values()).lower()
                matches=sum(w in text for w in words)
                print(lang,'matched',matches,'of',len(words),'wrong directions',errors,flush=True)
                assert matches>=3 and not errors
            assert len(server.received)>=6
            assert any(count==4 for _,_,count in server.received), 'Adjacent speech lost translation context'
            print('PASS real cached English/Chinese speech through both translation directions')

if __name__=='__main__':run()
