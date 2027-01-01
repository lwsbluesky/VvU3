"""Compare channel-to-visible delay on synthetic live data sent at playback speed."""
import json
from statistics import median
import subprocess
import time

from regression_desktop import Fixture, OUT, PROOF, app, invoke, portable, station, wait
from test_mouse_playback import windows


class Paced(Fixture):
    def do_GET(self):
        if self.path.endswith('.m3u8'):
            return self.reply(self.server.files['live.m3u8'], 'application/vnd.apple.mpegurl')
        if not self.path.endswith('.ts'):
            return self.send_error(404)
        hls = self.path.startswith('/live')
        data = self.server.files[self.path[1:]] if hls else self.server.stream
        self.send_response(200)
        self.send_header('Content-Type', 'video/mp2t')
        if hls:
            self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        # Send 20 ms of media at a time. Each HLS segment spans 2 s.
        chunk = (len(data) + 99) // 100 if hls else 3000
        start = time.perf_counter()
        try:
            for i in range(0, len(data), chunk):
                time.sleep(max(0, start + .02 * (i // chunk) - time.perf_counter()))
                self.wfile.write(data[i:i+chunk])
        except (ConnectionResetError, BrokenPipeError, ConnectionAbortedError):
            pass  # the next tune closes the previous stream


def exercise(page, server):
    js = page.evaluate
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]
    wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
    playlist = '\n'.join(f'{kind}{i},{server.base}/ch{i}.{kind}' for kind in ('ts', 'm3u8') for i in range(2))
    assert invoke(page, 'import_text', text=playlist) == 4
    js('sourceAdded(4)')
    result = {'sha256': PROOF}
    for offset, kind in [(0, 'ts'), (2, 'hls')]:
        samples = []
        for attempt in range(7):  # exclude the cold start of each format
            index = offset + attempt % 2
            start = time.perf_counter()
            js('i=>play(channels[i])', index)
            while not (js('i=>current===channels[i].id && videoReady() && lastStatus.playback.width===320', index)
                       and len(windows(page.pid, 'VvU3.Video', main)) == 1):
                assert time.perf_counter() - start < 12, 'tune timeout'
                time.sleep(.005)
            if attempt:
                samples.append(round(1000 * (time.perf_counter() - start), 1))
        result[kind] = dict(switch_ms=samples, median_ms=round(median(samples), 2))
        print(kind, result[kind], flush=True)
    js("action('stop')")
    return result


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    with portable(playback_only=True) as folder, station(folder) as server:
        server.RequestHandlerClass = Paced
        server.stream = subprocess.check_output([
            'ffmpeg', '-nostdin', '-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i',
            'testsrc2=size=320x180:rate=25', '-f', 'lavfi', '-i', 'sine=sample_rate=48000',
            '-t', '15', '-c:v', 'libx264', '-g', '25', '-preset', 'ultrafast', '-b:v', '600k',
            '-c:a', 'aac', '-muxrate', '1200k', '-f', 'mpegts', 'pipe:1'], timeout=30)
        with app(folder) as page:
            result = exercise(page, server)
    (OUT/'paced.json').write_text(json.dumps(result, indent=2), encoding='utf8')
