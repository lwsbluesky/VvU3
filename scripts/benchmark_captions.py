"""Optional real SenseVoice + local delayed translation sample on the QA desktop."""
import hashlib
import json
import shutil
import time

from benchmark_resources import sample
from regression_desktop import ROOT, Fixture, OUT, PROOF, app, invoke, portable, station, wait


class Delayed(Fixture):
    def do_POST(self):
        assert self.path == '/translate'
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        text = request['messages'][-1]['content']
        self.server.lines.append(text)
        time.sleep(.4)
        self.reply(json.dumps({'choices': [{'message': {'content': '本地测试译文'}}]}).encode(), 'application/json')


def run():
    with portable() as folder, station(folder, speech=True) as server:
        server.RequestHandlerClass = Delayed
        server.lines = []
        server.playlist = f'#EXTM3U\n#EXTINF:-1,Fixture\n{server.base}/live.m3u8'
        directory = folder/'data/models'
        directory.mkdir(exist_ok=True)
        for name in ['sensevoice.tokens', 'model.int8.onnx']:
            shutil.copyfile(ROOT/'.tools/qa-asr'/name, directory/name)
        with (directory/'model.int8.onnx').open('rb') as fp:
            sha = hashlib.sha256()
            for chunk in iter(lambda: fp.read(1 << 20), b''):
                sha.update(chunk)
        (directory/'sensevoice.ready').write_text(sha.hexdigest())
        with app(folder) as page:
            js = page.evaluate
            def cmd(name, **kw): return invoke(page, name, **kw)
            wait(lambda: js("!document.body.classList.contains('booting')"))
            cmd('save_source', profile=dict(kind='url', url=server.base+'/list.m3u', name='Synthetic', subtitles=True))
            cfg = cmd('get_settings')
            cfg.update(asr_mode='offline', offline_model='sensevoice', asr_language='en', language_models={},
                       ai_endpoint=server.base+'/translate', ai_model='fixture', translate_subtitles=True,
                       record_captions=True, target_language='zh', skip_target_language=False)
            cmd('save_settings', settings=cfg)
            js('loadCatalog().then(()=>play(channels[0]))')
            wait(lambda: cmd('caption_status')['translation']=='本地测试译文', 14)
            data = sample(page)
            records = cmd('get_journal')
            pairs = sum(row['translation']=='本地测试译文' for row in records)
            data.update(sha256=PROOF, lines=len(records), pairs=pairs, requests=len(server.lines))
            print(data, flush=True)
            (OUT/'caption-resources.json').write_text(json.dumps(data, indent=2), encoding='utf8')
            assert pairs >= 3 and pairs == len(records), data
            assert cmd('status')['playback']['phase'] == 'playing'
            js("action('stop')")


if __name__ == '__main__':
    run()
