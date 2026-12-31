"""Optional real-model regression. A local model directory is required; no network."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import wave

ROOT = Path(__file__).resolve().parents[1]


def run(runtime, models):
    assert (models / 'model.int8.onnx').is_file() and (models / 'sensevoice.tokens').is_file()
    env = {k:v for k,v in os.environ.items() if not k.upper().startswith('VVU3_')}
    env.update(VVU3_ASR_MODE='offline', VVU3_ASR_LANGUAGE='en', VVU3_OFFLINE_MODEL='sensevoice',
               VVU3_MODELS_DIR=str(models), VVU3_TRANSLATE_SUBTITLES='false')
    with tempfile.TemporaryDirectory(prefix='sense-test-') as d:
        silence=Path(d)/'quiet.wav'
        with wave.open(str(silence),'wb') as w:
            w.setparams((1,2,16000,0,'NONE',''));w.writeframes(bytes(64000))
        def send(requests):
            payload=''.join(json.dumps(dict(id=i,session=dict(generation=1,epoch=0),operation=op,
                            text='',audio_path=str(path)))+'\n' for i,op,path in requests)
            p=subprocess.run([str(runtime/'vvu3-ai-engine.exe')],env=env,input=payload,
                             text=True,encoding='utf8',capture_output=True,check=True,timeout=45)
            responses=[json.loads(line) for line in p.stdout.splitlines()]
            assert len(responses)==len(requests)
            return responses
        hello=ROOT/'runtime/test-greeting.wav'
        replies=send([(1,'stream',hello),(2,'stream_probe',silence),(4,'stream',hello),(5,'transcribe',hello)])
        assert all(r['ok'] for r in replies)
        first,quiet,after=[json.loads(r['text']) for r in replies[:3]]
        assert 'hello' in first['original'].lower() and first['detected_language']=='en'
        assert not quiet['original'] and first['original']==after['original']
        assert 'hello' in replies[3]['text'].lower()
        # The same two-second busy hop is buffered with available context,
        # and returned immediately for a shallow live cache, even on a probe.
        busy=Path(d)/'busy.wav'
        subprocess.run(['ffmpeg','-nostdin','-v','error','-i',str(hello),'-af','apad','-t','2',
                        '-ar','16000','-ac','1',str(busy)],check=True,timeout=20)
        replies=send([(0,'stream_init',None),(1,'stream',busy),(2,'stream_now_probe',busy),
                      (3,'stream',busy),(4,'stream_now',busy)])
        assert all(r['ok'] for r in replies)
        now,waiting,merged=[json.loads(r['text']) for r in replies[2:]]
        assert 'hello' in now['original'].lower() and now['probed'] and 0<now['start_back_ms']<=2000
        assert waiting['listening'] and merged['start_back_ms']>2000
        # A preview must neither consume the full window nor flush a pending merge.
        replies=send([(1,'stream_now',busy),(2,'stream_preview',busy),(2,'stream',busy),
                      (3,'stream_preview',busy),(3,'stream_now',busy)])
        assert all(r['ok'] for r in replies)
        preview,pending,skipped,final=[json.loads(r['text']) for r in replies[1:]]
        assert preview['original'] and pending['listening'] and not skipped['original']
        assert final['start_back_ms']>2000 and final['original']==merged['original']
        env['VVU3_ASR_LANGUAGE']='de'
        assert not send([(1,'stream',hello)])[0]['ok']
        env.update(VVU3_ASR_LANGUAGE='zh',VVU3_MODELS_DIR=d)
        (Path(d)/'model.int8.onnx').write_bytes(b'not a model')
        (Path(d)/'sensevoice.tokens').write_bytes(b'not a vocabulary')
        assert not send([(1,'stream',hello)])[0]['ok']
        print('PASS SenseVoice cached stream, silence, discontinuity, transcription, language and integrity checks')


if __name__=='__main__':
    run(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
