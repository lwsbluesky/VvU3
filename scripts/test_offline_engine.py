"""Exercise the packaged offline recognition worker with a synthetic speech fixture."""
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
RUNTIME = Path(sys.argv.pop(1)).resolve() if len(sys.argv) > 1 else ROOT / 'target/debug'

class OfflineTests(unittest.TestCase):
    def request(self, operation='transcribe', language='en', model='tiny', stream=False):
        env = {k: v for k, v in os.environ.items() if not k.startswith('VVU3_')}
        whisper = RUNTIME / 'whisper/whisper-cli.exe'
        if not whisper.exists():
            whisper = ROOT / 'runtime/whisper/whisper-cli.exe'
        env.update(VVU3_ASR_MODE='offline', VVU3_OFFLINE_MODEL=model,
                   VVU3_MODELS_DIR=str(ROOT / 'reports/fixtures'),
                   VVU3_WHISPER_CLI=str(whisper), VVU3_ASR_LANGUAGE=language,
                   VVU3_TRANSLATE_SUBTITLES='false')
        job = dict(id=7, session=dict(generation=4, epoch=1), operation=operation,
                   text='', audio_path=str(ROOT / 'runtime/test-greeting.wav'))
        if stream:
            # Prove this path does not launch the per-window CLI and reuses one model.
            env['VVU3_WHISPER_CLI']=str(whisper.with_name('no-cli-in-this-test.exe'))
            frames=''.join(json.dumps({**job, 'operation':op, 'id':i})+'\n'
                           for i,op in enumerate(('stream','stream_probe','stream'),1))
            result=subprocess.run([str(RUNTIME/'vvu3-ai-engine.exe')],input=frames,
                                  text=True,encoding='utf-8',capture_output=True,env=env,timeout=75,check=True)
            self.assertEqual(len(result.stdout.splitlines()),3)
            for frame in result.stdout.splitlines():
                self.assertTrue(json.loads(frame)['ok'],json.loads(frame).get('error'))
            self.assertEqual(result.stderr.count('whisper_model_load: model size'),1)
            return [json.loads(line) for line in result.stdout.splitlines()]
        result = subprocess.run([str(RUNTIME / 'vvu3-ai-engine.exe')],
                                input=json.dumps(job)+'\n', text=True, encoding='utf-8',
                                capture_output=True, env=env, timeout=110, check=True)
        return json.loads(result.stdout)

    def test_three_live_windows_one_model_load(self):
        frames=self.request(stream=True)
        self.assertEqual([r['id'] for r in frames],[1,2,3])
        for r in frames:
            self.assertTrue(r['ok'])
            self.assertEqual(r['session'],dict(generation=4,epoch=1))
            self.assertNotIn('translation',json.loads(r['text']))
        self.assertIn('hello',json.loads(frames[0]['text'])['original'].lower())
        self.assertIn('hello',json.loads(frames[2]['text'])['original'].lower())
        for frame in frames:
            cue=json.loads(frame['text'])
            if cue['original']:
                self.assertGreater(cue['start_back_ms'], cue['end_back_ms'])

    def test_actual_recognition(self):
        result = self.request()
        self.assertTrue(result['ok'], result)
        self.assertIn('hello', result['text'].lower())
        self.assertEqual(result['session'], dict(generation=4, epoch=1))

    def test_caption_probe(self):
        result = self.request('caption_probe')
        self.assertTrue(result['ok'], result)
        caption = json.loads(result['text'])
        self.assertIn('hello', caption['original'].lower())
        self.assertEqual(caption['translation'], '')
        self.assertEqual(caption['detected_language'], 'en')

    def test_missing_model_is_error(self):
        result = self.request(model='base')
        self.assertFalse(result['ok'])
        self.assertIn('模型', result['error'])

if __name__ == '__main__':
    unittest.main()
