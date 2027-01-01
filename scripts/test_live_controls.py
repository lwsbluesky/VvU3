"""Local synthetic rolling HLS, a delayed switch, and accelerated live MPEG-TS."""
from collections import Counter
import json
import re
from statistics import median
import subprocess
import threading
import time

from regression_desktop import Fixture, OUT, PROOF, app, invoke, portable, station, wait
from test_mouse_playback import mouse, u, windows


class RollingHls(Fixture):
    """Local channels, same synthetic encoding. Publish one new segment every 2s."""
    def do_GET(self):
        srv = self.server
        playlist = re.fullmatch(r'/ch([0-9])\.m3u8', self.path)
        if playlist:
            channel = playlist[1]
            first = int((time.monotonic() - srv.start) / 2)
            lines = ['#EXTM3U', '#EXT-X-VERSION:3', '#EXT-X-TARGETDURATION:2',
                     f'#EXT-X-MEDIA-SEQUENCE:{first}',
                     f'#EXT-X-DISCONTINUITY-SEQUENCE:{first // srv.count}']
            for seq in range(first, first + 5):
                if seq > first and seq % srv.count == 0:
                    lines.append('#EXT-X-DISCONTINUITY')  # generated timestamps restart
                lines += ['#EXTINF:2.0,', f'ch{channel}/{seq}.ts']
            return self.reply(('\n'.join(lines) + '\n').encode(), 'application/vnd.apple.mpegurl')
        segment = re.fullmatch(r'/ch([0-9])/(\d+)\.ts', self.path)
        if not segment:
            return self.send_error(404)
        data = srv.files[f'live{int(segment[2]) % srv.count}.ts']
        self.reply(data, 'video/mp2t')
        with srv.lock:
            srv.segments[segment[1]] += 1
            srv.payload[segment[1]] += len(data)


class Channels(RollingHls):
    def do_GET(self):
        srv = self.server
        if self.path == '/history.ts':
            # Send over half an hour of low-bitrate timestamped packets without
            # a length, byte ranges, end marker or server-side seek support.
            srv.connections += 1
            self.send_response(200)
            self.send_header('Content-Type', 'video/mp2t')
            self.end_headers()
            try:
                self.wfile.write(srv.history)
                srv.sent.set()
                srv.release.wait(80)
            except (ConnectionError, OSError):
                pass
            return
        if self.path == '/ch2.m3u8':
            srv.blocked.set()
            srv.unblock.wait(10)
        return super().do_GET()


def exercise(page, srv):
    js = page.evaluate
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]
    hosts = lambda: windows(page.pid, 'VvU3.Video', main)
    status = lambda: invoke(page, 'status')
    pb = lambda: status()['playback']
    wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
    srv.segments, srv.payload, srv.lock = Counter(), Counter(), threading.Lock()
    srv.count = sum(k.startswith('live') and k.endswith('.ts') for k in srv.files)
    srv.start = time.monotonic()
    srv.RequestHandlerClass = Channels
    playlist = '#EXTM3U\n' + '\n'.join(f'#EXTINF:-1,Channel {i}\n{srv.base}/ch{i}.m3u8' for i in range(4))
    playlist += f'\n#EXTINF:-1,History\n{srv.base}/history.ts'
    assert invoke(page, 'import_text', text=playlist) == 5
    js('sourceAdded(5).then(()=>play(channels[1]))')
    assert js("!document.querySelector('#profile-neighbor_mode')")

    def playing(index):
        until = time.perf_counter()+10
        while time.perf_counter() < until:
            if js('i=>current===channels[i].id && videoReady()', index) and len(hosts()) == 1:
                data = status()
                assert data['videoId'] == u.GetDlgCtrlID(hosts()[0])
                assert data['playback']['phase'] == 'playing' and 'neighbors' not in data
                return data
            time.sleep(.01)
        raise AssertionError(('not ready', index, pb()))

    def press(name, count=1):
        code = {'Enter': 13, 'Escape': 27, 'ArrowLeft': 37, 'ArrowRight': 39}[name]
        for _ in range(count):
            for kind in ['keyDown', 'keyUp']:
                page.send('Input.dispatchKeyEvent', type=kind, key=name, code=name, windowsVirtualKeyCode=code)
        js('seekWork')

    def fullscreen(expected):
        wait(lambda: js('!windowBusy && cinema===%s' % json.dumps(expected)) and
             invoke(page, 'window_mode')['fullscreen'] == expected)

    first = playing(1)
    assert invoke(page, 'get_settings')['theme'] == 'dark'
    assert js("document.body.dataset.theme==='dark' && !$('player-ai-open') && !!$('ai-open')")
    js("$('ai-open').click()")
    wait(lambda: js("$('ai-dialog').open"))
    js("closeDialog('ai-dialog')")
    playing(1)
    time.sleep(1.5)
    assert set(srv.segments) == {'1'}, srv.segments
    # Selecting a row leaves it focused until a native video click hands
    # keyboard control back to the surface. Neither Enter may reload the row.
    js("document.querySelector('.channel-row.selected').focus()")
    press('Enter', 2); fullscreen(True)
    press('Escape'); fullscreen(False)
    assert status()['session'] == first['session']
    x, y = js('''(()=>{
      const row=document.querySelector('.channel-row.selected'),r=row.getBoundingClientRect();
      return [r.left+r.width/2,r.top+r.height/2];
    })()''')
    for kind in ['mousePressed','mouseReleased']:
        page.send('Input.dispatchMouseEvent',type=kind,button='left',x=x,y=y,clickCount=1)
    wait(lambda: status()['session'] != first['session'])
    first = playing(1)
    assert js("document.activeElement.matches('.channel-row.selected')")
    mouse(hosts()[0])
    wait(lambda: js('document.activeElement===surface'))
    press('Enter', 2); fullscreen(True)
    assert status()['session'] == first['session']
    # On an inactive desktop the system cursor is not available. Exercise
    # stationary, motion, rearm and exit without moving the user's pointer.
    hidden = "getComputedStyle(surface).cursor==='none'"
    time.sleep(2.5)
    assert not js(hidden)
    wait(lambda: js(hidden), 1.5)
    assert u.SendMessageW(hosts()[0], 0x20, hosts()[0], 1 | (0x200 << 16)) == 1
    page.send('Input.dispatchMouseEvent', type='mouseMoved', x=70, y=70)
    wait(lambda: not js(hidden), 1)
    time.sleep(2.5)
    assert not js(hidden)
    wait(lambda: js(hidden), 1.5)
    press('Escape'); fullscreen(False)
    assert not js(hidden)
    print('PASS dark default, single subtitle entry, focused row, native click and 3 s cursor idle', flush=True)
    js("$('next').focus()")
    press('Enter', 2); fullscreen(True)
    press('Enter', 2); fullscreen(False)
    press('Enter', 2); fullscreen(True)
    press('Escape'); fullscreen(False)
    assert status()['session'] == first['session']
    print('PASS double Enter, Esc, no accidental button activation', flush=True)
    js('switchChannel(1)')
    assert srv.blocked.wait(3)
    assert pb()['phase'] == 'loading'
    for _ in range(70):
        assert not hosts(), 'old frame visible while new stream is unavailable'
        time.sleep(.01)
    srv.unblock.set()
    playing(2)
    time.sleep(1)
    assert set(srv.segments) == {'1', '2'}
    js("action('volume',36).then(()=>action('mute'))")
    times = []
    for step, index in [(-1, 1), (-1, 0), (1, 1), (1, 2)] * 2:
        started = time.perf_counter()
        js('step=>switchChannel(step)', step)
        data = playing(index)
        times.append(round(1000*(time.perf_counter()-started), 1))
        assert data['playback']['muted'] and data['playback']['volume'] == 36
    assert '3' not in srv.segments
    print('PASS single stream, old host hidden, eight switches median ms', median(times), flush=True)
    js('play(channels[4])')
    playing(4)
    js("action('pause')")
    assert srv.sent.wait(12), 'live history was not read ahead'
    time.sleep(.6)
    print('paused synthetic live stream', pb(), flush=True)
    press('ArrowRight', 3)
    wait(lambda: 44 <= pb()['position'] <= 48)
    press('ArrowLeft', 2)
    wait(lambda: 14 <= pb()['position'] <= 18)
    press('ArrowRight', 121)
    wait(lambda: pb()['position'] > 1800, 15)
    edge = pb()['position']
    print('live edge', edge, flush=True)
    assert 1807 < edge <= 1813 and pb()['paused']
    press('ArrowLeft', 122)
    wait(lambda: abs(pb()['position'] - (edge-1800)) < 1, 15)
    assert srv.connections == 1
    print('PASS accumulated 15 s taps, 30 min limit and return to edge in one connection', flush=True)
    js('play(channels[0])');playing(0)
    press('ArrowLeft')
    assert pb()['position'] < 6 and not pb()['paused']
    js("action('stop')")
    wait(lambda: not hosts() and pb()['phase']=='idle')
    return dict(sha256=PROOF, switch_ms=times, median_ms=median(times), edge_seconds=edge)


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    with portable(playback_only=True) as folder, station(folder) as server:
        server.history = subprocess.check_output([
            'ffmpeg', '-nostdin', '-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i',
            'color=blue:size=160x90:rate=5', '-t', '1812', '-c:v', 'libx264', '-g', '5',
            '-preset', 'ultrafast', '-f', 'mpegts', 'pipe:1'], timeout=40)
        server.release, server.sent = threading.Event(), threading.Event()
        server.blocked, server.unblock = threading.Event(), threading.Event()
        server.connections = 0
        try:
            with app(folder) as page:
                result = exercise(page, server)
        finally:
            server.release.set(); server.unblock.set()
    (OUT/'live-controls.json').write_text(json.dumps(result, indent=2), encoding='utf8')
