"""Local-only native UI fixtures. Recognition responses are synthetic."""
import argparse
import base64
import ctypes
from ctypes import wintypes
import gzip
import http.server
import json
from pathlib import Path
import shutil
import struct
import time
import threading
import zlib

ROOT = Path(__file__).resolve().parents[1]
STATS = {'media': 0, 'replay': 0, 'logos': 0, 'asr': 0, 'translation': 0}


def protect(value):
    class Blob(ctypes.Structure):
        _fields_ = [('size', wintypes.DWORD), ('data', ctypes.POINTER(ctypes.c_byte))]
    data = json.dumps(value, ensure_ascii=False).encode()
    buffer = ctypes.create_string_buffer(data)
    source = Blob(len(data), ctypes.cast(buffer, ctypes.POINTER(ctypes.c_byte)))
    output = Blob()
    if not ctypes.windll.crypt32.CryptProtectData(ctypes.byref(source), None, None, None, None, 1, ctypes.byref(output)):
        raise ctypes.WinError()
    try:
        return {'protected': base64.b64encode(ctypes.string_at(output.data, output.size)).decode()}
    finally:
        ctypes.windll.kernel32.LocalFree(output.data)


def png():
    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    pixels = b''.join(bytes([0]) + b''.join(bytes((40, 200 if (x // 4 + y // 4) % 2 else 70, 170)) for x in range(32)) for y in range(32))
    return bytes.fromhex('89504e470d0a1a0a') + chunk(b'IHDR', struct.pack('>IIBBBBB', 32, 32, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(pixels)) + chunk(b'IEND', b'')


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def output(self, data, kind='application/json'):
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.startswith('/media.mp4'):
            STATS['media'] += 1
            if 'start=' in self.path:
                STATS['replay'] += 1
            try:
                self.output((ROOT / 'reports/fixtures/feature-test.mp4').read_bytes(), 'video/mp4')
            except (BrokenPipeError, ConnectionResetError):
                pass
        elif self.path == '/logo.png':
            STATS['logos'] += 1
            self.output(png(), 'image/png')
        elif self.path == '/guide.xml.gz':
            self.output(self.server.guide, 'application/gzip')
        elif self.path == '/channels.m3u':
            self.output(self.server.playlist.encode(), 'audio/x-mpegurl')
        elif self.path == '/state':
            self.output(json.dumps(STATS).encode())
        elif self.path == '/shutdown':
            self.output(json.dumps(STATS).encode())
            threading.Thread(target=self.server.shutdown, daemon=True).start()
        else:
            self.send_error(404)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.path == '/v1/audio/transcriptions':
            if b'RIFF' not in body or b'audio/wav' not in body:
                self.send_error(400)
                return
            STATS['asr'] += 1
            self.output(json.dumps({'text': 'Local synthetic subtitle test.'}).encode())
        elif self.path == '/v1/chat/completions':
            STATS['translation'] += 1
            self.output(json.dumps({'choices': [{'message': {'content': '本地合成字幕测试。'}}]}, ensure_ascii=False).encode())
        else:
            self.send_error(404)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--app-dir', default='reports/fixtures/feature-ui-app')
    options = parser.parse_args()
    app = ROOT / options.app_dir
    if app.exists():
        raise SystemExit('Fixture directory already exists; choose a fresh directory.')
    app.mkdir(parents=True)
    for name in ['vvu3.exe', 'vvu3-ai-engine.exe']:
        shutil.copy2(ROOT / 'target/debug' / name, app / name)
    (app / 'portable.flag').write_text('Local synthetic fixture only.')
    data = app / 'data'
    data.mkdir()
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    server.daemon_threads = True
    base = f'http://127.0.0.1:{server.server_port}'
    clock = int(time.time())
    stamp = lambda value: time.strftime('%Y%m%d%H%M%S +0000', time.gmtime(value))
    xml = f'<tv><channel id="one"><display-name>CCTV1</display-name><icon src="{base}/logo.png"/></channel><programme channel="one" start="{stamp(clock-3600)}" stop="{stamp(clock-600)}"><title>已播测试节目</title><desc>仅用于回看路径验证</desc></programme><programme channel="one" start="{stamp(clock-600)}" stop="{stamp(clock+3600)}"><title>当前测试节目</title></programme></tv>'
    server.guide = gzip.compress(xml.encode())
    server.playlist = f'#EXTM3U url-tvg="{base}/guide.xml.gz"\n'
    channels = []
    for i, name in enumerate(['CCTV1', 'CCTV1高清', 'CCTV1', 'CCTV4', 'CCTV4K']):
        route = {'id': str(i), 'url': f'{base}/media.mp4?route={i}', 'headers': {},
                 'catchup': '?start={utc}&end={utcend}', 'catchup_mode': 'append', 'catchup_days': 7}
        logo = f'{base}/logo.png' if i != 1 else ''
        epg = 'one' if i < 3 else ''
        channels.append({'id': 'fixture-' + str(i), 'name': name, 'group': '测试频道', 'epg_id': epg,
                         'logo': logo, 'favorite': i == 2, 'routes': [route]})
        server.playlist += f'#EXTINF:-1 tvg-id="{epg}" tvg-logo="{logo}" catchup="append" catchup-days="7" catchup-source="?start={{utc}}&end={{utcend}}",{name}\n{route["url"]}\n'
    settings = {'epg_url': base + '/guide.xml.gz', 'asr_endpoint': base + '/v1/audio/transcriptions',
                'asr_model': 'fixture-whisper', 'asr_key': 'synthetic-asr-key', 'ai_endpoint': base + '/v1/chat/completions',
                'ai_model': 'fixture-translation', 'ai_key': 'synthetic-translation-key', 'translate_subtitles': True}
    for name, value in [('catalog.json', {'schema': 2, 'channels': channels}), ('settings.json', settings)]:
        (data / name).write_text(json.dumps(protect(value)), encoding='utf-8')
    info = {'base': base, 'application': str(app / 'vvu3.exe'), 'data': str(data),
            'note': 'All audio/transcription/guide/logo fixtures are local and synthetic.'}
    (ROOT / 'reports/feature-fixture.json').write_text(json.dumps(info, indent=2, ensure_ascii=False), encoding='utf-8')
    print(json.dumps(info, ensure_ascii=False), flush=True)
    try:
        server.serve_forever()
    finally:
        server.server_close()
        (ROOT / 'reports/feature-fixture-stats.json').write_text(json.dumps(STATS, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
