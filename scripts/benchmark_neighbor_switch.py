"""Local rolling-HLS comparison. Run via regression_background.py --cases benchmark_neighbor_switch.

The warm arm uses existing zoomed multi-view, NOT automatic prefetch. Timing ends
at player readiness and native host visibility, not display presentation.
"""
from collections import Counter
import json
import re
from statistics import median
import threading
import time

from regression_desktop import Fixture, OUT, PROOF, app, invoke, portable, station, wait
from test_mouse_playback import u, windows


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


def traffic(server, neighbours):
    # Count only steady-state TS payload, not setup bursts, headers or playlists.
    time.sleep(3)
    with server.lock:
        before = server.segments.copy(), server.payload.copy()
    time.sleep(8)
    with server.lock:
        counts = server.segments - before[0]
        sizes = server.payload - before[1]
    expected = [{'1'}, {'1', '2'}, {'0', '1', '2'}][neighbours]
    assert set(counts) == expected, counts
    return dict(seconds=8, streams=len(counts), segments=sum(counts.values()),
                payload_bytes=sum(sizes.values()))


def switches(page, main, neighbours):
    js = page.evaluate
    times = []
    index = 1
    # One neighbour models repeated toggling of two stations, not a prediction
    # hit rate. The other two arms visit both neighbours in the same order.
    steps = [1, -1] * 6 if neighbours == 1 else [1, -1, -1, 1] * 3
    for step in steps:
        index += step
        old = invoke(page, 'status')
        started = time.perf_counter()
        js('step=>switchChannel(step)', step)
        assert js('i=>current===filtered[i].id && !pendingTune', index)
        while time.perf_counter() - started < 6:
            status = invoke(page, 'status')
            pb = status['playback']
            if (status['session'] != old['session'] and pb['phase'] == 'playing'
                    and pb['width'] == 320 and not pb['buffering']):
                hosts = windows(page.pid, 'VvU3.Video', main)
                if len(hosts) == 1 and u.GetDlgCtrlID(hosts[0]) == status['videoId']:
                    break
            time.sleep(.005)
        else:
            raise AssertionError('selected player was not ready and visible')
        times.append(round((time.perf_counter() - started) * 1000, 1))
        assert (old['videoId'] != status['videoId']) == bool(neighbours)
        assert not pb['muted']
        others = invoke(page, 'multi_status')
        assert len(others) == neighbours
        assert all(p['playback']['muted'] for p in others)
        time.sleep(.18)
    return steps, times


def run(page, server):
    js = page.evaluate
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]
    wait(lambda: js("!isLoading && performance.getEntriesByName('catalog-ready').length"))
    server.segments, server.payload, server.lock = Counter(), Counter(), threading.Lock()
    server.count = len([k for k in server.files if k.startswith('live') and k.endswith('.ts')])
    assert server.count >= 5
    server.start = time.monotonic()
    server.RequestHandlerClass = RollingHls
    playlist = '\n'.join(f'Fixture {i},{server.base}/ch{i}.m3u8' for i in range(3))
    assert invoke(page, 'import_text', text=playlist) == 3
    js('loadCatalog().then(()=>play(channels[1]))')
    wait(lambda: invoke(page, 'status')['playback']['position'] > .3)
    assert js('filtered.length===3 && current===filtered[1].id')
    report = dict(sha256=PROOF, fixture='local rolling HLS, 320x180, silent, 5 x 2s',
                  metric='switchChannel to playing + selected native host visible (ms)')
    for neighbours, label in enumerate(('normal', 'one', 'primed')):
        if neighbours:
            js('i=>addPane(filtered[i])', 2 if neighbours == 1 else 0)

            def primed():
                panes = invoke(page, 'multi_status')
                return len(panes) == neighbours and all(p['playback']['muted'] and
                    p['playback']['position'] > .3 for p in panes)

            wait(primed)
            js('setZoom(true)')
            wait(lambda: len(windows(page.pid, 'VvU3.Video', main)) == 1)
        usage = traffic(server, neighbours)
        steps, times = switches(page, main, neighbours)
        report[label] = dict(steps=steps, samples_ms=times,
                             median_ms=round(median(times), 1), steady=usage)
    return report


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    with portable() as folder, station(folder) as server, app(folder) as page:
        result = run(page, server)
    (OUT/'neighbor-switch.json').write_text(json.dumps(result, indent=2), encoding='utf8')
    print('PASS synthetic neighbour switching:', result['normal']['median_ms'],
          'vs', result['one']['median_ms'], 'vs', result['primed']['median_ms'], 'ms')
