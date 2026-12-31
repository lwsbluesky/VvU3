"""Integration checks against the actual worker; local synthetic HTTP responses only."""
import http.server
import json
import os
import pathlib
import subprocess
import sys
import threading
import unittest
import tempfile
import wave

ROOT = pathlib.Path(__file__).resolve().parents[1]
ENGINE = pathlib.Path(sys.argv.pop(1)) if len(sys.argv) > 1 else ROOT / 'target/debug/vvu3-ai-engine.exe'

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers['Content-Length'])
        raw = self.rfile.read(size)
        if self.path in ('/v1/audio/transcriptions', '/v1/tools/asr'):
            self.server.received.append({'multipart': raw, 'content_type': self.headers['Content-Type']})
            body = json.dumps({'text': 'Synthetic recognized sentence.'}).encode()
            self.send_response(200)
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        request = json.loads(raw)
        self.server.received.append(request)
        if self.path == '/failure':
            self.send_response(429)
            self.end_headers()
            return
        reply='测试译文'
        if self.path=='/en' and 'into English only' in request['messages'][0]['content']:
            reply='Good morning!'
        if self.path=='/fragment': reply='That.'
        if self.path=='/echo': reply=request['messages'][-1]['content']
        body = json.dumps({'choices': [{'message': {'content': reply}, 'finish_reason':'length' if self.path=='/truncated' else 'stop'}]}).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

class WorkerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        cls.server.received = []
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join()

    def send(self, operation='health', text='', path='/v1/chat/completions', audio_path=None, deepseek=False, target="auto"):
        env = {k: v for k, v in os.environ.items() if not k.startswith('VVU3_')}
        env.update(VVU3_SUBTITLE_TARGET=target, VVU3_AI_ENDPOINT=f'http://127.0.0.1:{self.server.server_port}{path}',
                   VVU3_AI_MODEL='test-fixture', VVU3_AI_KEY='synthetic-test-key')
        env.update(VVU3_ASR_ENDPOINT=f'http://127.0.0.1:{self.server.server_port}/v1/audio/transcriptions',
                   VVU3_ASR_MODEL='whisper-fixture', VVU3_ASR_KEY='synthetic-asr-key')
        if deepseek:
            env.update(VVU3_ASR_MODE='deepseek', VVU3_ASR_LANGUAGE='en',
                       VVU3_ASR_ENDPOINT=f'http://127.0.0.1:{self.server.server_port}/v1/tools/asr')
        job = {'id': 42, 'session': {'generation': 7, 'epoch': 2}, 'operation': operation, 'text': text}
        if audio_path is not None:
            job['audio_path'] = str(audio_path)
        result = subprocess.run([str(ENGINE)], input=json.dumps(job)+'\n', text=True, encoding='utf-8',
                                capture_output=True, env=env, timeout=55, check=True)
        response = json.loads(result.stdout)
        self.assertEqual(response['id'], job['id'])
        self.assertEqual(response['session'], job['session'])
        self.assertEqual(result.stderr, '')
        return response

    def test_live_fragment_is_not_a_translation(self):
        self.assertFalse(self.send('translate_live', '天气晴朗', path='/fragment')['ok'])
        self.assertTrue(self.send('translate_live', '那个', path='/fragment')['ok'])
        self.assertTrue(self.send('translate', '那个', path='/fragment')['ok'])

    def test_health(self):
        self.assertTrue(self.send()['ok'])

    def test_translation_calls_configured_service(self):
        response = self.send('translate', 'Synthetic test sentence')
        self.assertTrue(response['ok'])
        self.assertEqual(response['text'], '测试译文')
        self.assertEqual(self.server.received[-1]['messages'][-1]['content'], 'Synthetic test sentence')

    def test_detect_direction_and_reject_same_language(self):
        english=self.send('translate','早上好！',path='/en')
        self.assertEqual(english['text'],'Good morning!')
        self.assertEqual(self.send('translate','Good morning!')['text'],'测试译文')
        self.assertIn('Simplified Chinese',self.server.received[-1]['messages'][0]['content'])
        for source,path in [('早上好！','/wrong'),('早上好！','/echo'),('Good morning!','/echo')]:
            result=self.send('translate',source,path=path)
            self.assertFalse(result['ok']);self.assertEqual(result['text'],'')
            self.assertIn('语言',result['error'])

    def test_fixed_target_uses_same_language_for_prompt_and_check_but_not_manual_requests(self):
        live=self.send('translate_live','Bonjour !',path='/en',target='en')
        self.assertEqual(live['text'],'Good morning!')
        self.assertIn('into English only',self.server.received[-1]['messages'][0]['content'])
        self.assertFalse(self.send('translate_live','Bonjour !',target='en')['ok'])
        self.assertEqual(self.send('translate','Bonjour !',target='en')['text'],'测试译文')

    def test_live_context_is_limited_to_the_last_adjacent_same_direction_cue(self):
        env={k:v for k,v in os.environ.items() if not k.startswith('VVU3_')}
        env.update(VVU3_AI_ENDPOINT=f'http://127.0.0.1:{self.server.server_port}/en',VVU3_AI_MODEL='fixture')
        start=len(self.server.received)
        cases=[(1,1,'first'),(2,1,'second'),(3,1,'third'),(4,1,'早上好'),(5,2,'早上好'),(7,2,'早上好'),(8,2,'早上好')]
        frames=''.join(json.dumps(dict(id=i,session=dict(generation=g,epoch=0),operation='translate' if i==8 else 'translate_live',text=t))+'\n' for i,g,t in cases)
        output=subprocess.run([str(ENGINE)],input=frames,text=True,encoding='utf8',capture_output=True,env=env,timeout=20,check=True)
        self.assertTrue(all(json.loads(line)['ok'] for line in output.stdout.splitlines()))
        messages=[x['messages'] for x in self.server.received[start:]]
        self.assertEqual([len(m) for m in messages],[2,4,4,2,2,2,2])
        self.assertEqual([m['content'] for m in messages[2][1:]],['second','测试译文','third'])

    def test_truncated_translation_is_not_shown(self):
        response = self.send('translate', 'The railway is not closed.', '/truncated')
        self.assertFalse(response['ok'])
        self.assertIn('不完整',response['error'])

    def test_http_error_does_not_become_translation(self):
        response = self.send('translate', 'Synthetic test sentence', '/failure')
        self.assertFalse(response['ok'])
        self.assertEqual(response['text'], '')
        self.assertIn('429', response['error'])

    def test_empty_text(self):
        self.assertFalse(self.send('translate', '')['ok'])

    def test_missing_audio_is_rejected(self):
        self.assertFalse(self.send('transcribe')['ok'])

    def audio_fixture(self, directory):
        path = pathlib.Path(directory) / 'silent-fixture.wav'
        with wave.open(str(path), 'wb') as output:
            output.setparams((1, 2, 16000, 0, 'NONE', 'not compressed'))
            output.writeframes(bytes(16000 * 2 * 2))
        return path

    def test_transcription_decodes_audio_and_sends_multipart(self):
        with tempfile.TemporaryDirectory() as directory:
            response = self.send('transcribe', audio_path=self.audio_fixture(directory))
        self.assertTrue(response['ok'], response.get('error'))
        self.assertEqual(response['text'], 'Synthetic recognized sentence.')
        payload = self.server.received[-1]
        self.assertIn('multipart/form-data', payload['content_type'])
        self.assertIn(b'RIFF', payload['multipart'])
        self.assertIn(b'whisper-fixture', payload['multipart'])
        self.assertIn(b'audio/wav', payload['multipart'])

    def test_live_recognition_does_not_wait_for_translation_or_double_upload(self):
        for operation in ('recognize','recognize_probe'):
            start = len(self.server.received)
            with tempfile.TemporaryDirectory() as directory:
                response = self.send(operation, audio_path=self.audio_fixture(directory))
            self.assertTrue(response['ok'])
            self.assertEqual(len(self.server.received)-start,1)
            self.assertIn('multipart',self.server.received[-1])
            self.assertNotIn('translation',json.loads(response['text']))

    def test_caption_keeps_both_languages(self):
        with tempfile.TemporaryDirectory() as directory:
            response = self.send('caption', audio_path=self.audio_fixture(directory))
        self.assertTrue(response['ok'], response.get('error'))
        payload = json.loads(response['text'])
        self.assertEqual(payload['original'], 'Synthetic recognized sentence.')
        self.assertEqual(payload['translation'], '测试译文')

    def test_legacy_deepseek_audio_mode_is_rejected_without_upload(self):
        start = len(self.server.received)
        with tempfile.TemporaryDirectory() as directory:
            response = self.send('caption_probe', audio_path=self.audio_fixture(directory), deepseek=True)
        self.assertFalse(response['ok'])
        self.assertIn('文字翻译', response['error'])
        self.assertEqual(len(self.server.received), start)

    def test_caption_keeps_original_when_translation_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            response = self.send('caption', path='/failure', audio_path=self.audio_fixture(directory))
        self.assertTrue(response['ok'], response.get('error'))
        payload = json.loads(response['text'])
        self.assertEqual(payload['original'], 'Synthetic recognized sentence.')
        self.assertEqual(payload['translation'], '')
        self.assertIn('429', payload['translation_error'])

    def test_oversize_frame_is_rejected(self):
        result = subprocess.run([str(ENGINE)], input='x'*65537+'\n', capture_output=True, text=True, timeout=5)
        self.assertEqual(result.stdout, '')

if __name__ == '__main__':
    unittest.main(verbosity=2)
