"""Automatic standbys, tested only against locally generated rolling HLS."""
from collections import Counter
import json
from statistics import median
import threading
import time

from benchmark_neighbor_switch import RollingHls
from regression_desktop import Fixture, OUT, PROOF, app, invoke, portable, station, wait
from test_mouse_playback import u, windows


class Channels(RollingHls):
    def do_GET(self):
        if self.path.startswith(('/alternate', '/archive', '/live')) or '?from=' in self.path:
            return Fixture.do_GET(self)
        if self.path == self.server.blocked:
            self.server.rejected += 1
            return self.send_error(404)
        return super().do_GET()


def exercise(page, srv):
    js = page.evaluate
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]
    wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
    srv.segments, srv.payload, srv.lock = Counter(), Counter(), threading.Lock()
    srv.count = sum(k.startswith('live') and k.endswith('.ts') for k in srv.files)
    srv.start, srv.blocked, srv.rejected = time.monotonic(), None, 0
    srv.RequestHandlerClass = Channels
    names = ['A0', 'B1', 'A2', 'B3', 'A4']
    def row(name, path):
        return (f'#EXTINF:-1 catchup="append" catchup-days="3" catchup-source="?from={{utc}}",Test {name}\n'
                f'{srv.base}/{path}.m3u8')
    playlist = '#EXTM3U\n' + '\n'.join(row(n, 'ch'+str(i)) for i, n in enumerate(names))
    playlist += '\n' + row('A2', 'alternate')
    assert invoke(page, 'import_text', text=playlist) == 5
    js('sourceAdded(5).then(()=>play(channels[1]))')
    ids = js('channels.map(c=>c.id)')
    source = js('catalogSource')
    status = lambda: invoke(page, 'status')
    cache = lambda: status()['neighbors']
    def playing(width=320):
        def ready():
            data = status()
            pb = data['playback']
            hosts = windows(page.pid, 'VvU3.Video', main)
            return (pb['phase'] == 'playing' and pb['width'] == width and not pb['buffering']
                    and len(hosts) == 1 and u.GetDlgCtrlID(hosts[0]) == data['videoId'] and data)
        deadline = time.perf_counter() + 10
        while time.perf_counter() < deadline:
            data = ready()
            if data:
                return data
            time.sleep(.005)
        raise AssertionError('selected player not ready or its native host is not uniquely visible')
    def primed(*indexes):
        want = {ids[i] for i in indexes}
        def check():
            state = cache()
            return set(state['ready']) == want and set(state['planned']) == want and not state['loading']
        try:
            wait(check)
        except AssertionError:
            print('expected', indexes, 'actual', cache(), js('[current, filtered.length, activePlayback, pendingTune]'))
            raise
        assert invoke(page, 'multi_status') == []
    def mode(value):
        before = status()['session']
        js("$('source-edit').click()")
        wait(lambda: js("$('source-dialog').open && !sourceSaving"))
        assert js("$('profile-neighbor_mode').value") == cache()['mode']
        js("m=>{$('profile-neighbor_mode').value=m;$('source-save').click()}", value)
        wait(lambda: js("!sourceSaving && !$('source-dialog').open"))
        assert cache()['mode'] == value and status()['session'] == before
        assert invoke(page, 'get_source', id=source)['neighbor_mode'] == value
    def switch(step, index, hit):
        old = status()
        started = time.perf_counter()
        js('step=>switchChannel(step)', step)
        data = playing()
        elapsed = round(1000*(time.perf_counter()-started), 1)
        assert js('current') == ids[index] and invoke(page, 'get_catalog')['current'] == ids[index]
        assert data['session']['generation'] == old['session']['generation']+1
        assert data['neighbors']['hit'] == hit and (data['videoId'] != old['videoId']) == hit
        for field in ('volume', 'muted'):
            assert data['playback'][field] == old['playback'][field]
        return elapsed

    playing()
    assert cache()['mode'] == 'off'
    time.sleep(1.5)
    assert set(srv.segments) == {'1'}, 'existing sources must not open standbys'
    steps = [(1, 2), (-1, 1), (-1, 0), (1, 1)] * 2
    js("action('volume',36).then(()=>action('mute'))")
    cold = [switch(step, i, False) for step, i in steps]
    mode('both')
    primed(0, 2)
    assert set(srv.segments).issuperset({'0', '1', '2'})
    warm = []
    for step, i in steps:
        warm.append(switch(step, i, True))
        primed((i-1) % 5, (i+1) % 5)
    assert status()['playback']['muted'] and status()['playback']['volume'] == 36
    js("action('mute')")
    print('PASS: disabled by default; automatic two-sided rotation, sound, one visible host', flush=True)

    js("$('search').value='B';filterChannels()")
    primed(3)
    switch(-1, 3, True)
    primed(1)
    switch(-1, 1, True)
    js("$('search').value='A';filterChannels()")
    primed()
    js("$('search').value='';filterChannels()")
    mode('direction')
    primed(0)
    switch(1, 2, False)
    primed(3)
    mode('both')
    primed(1, 3)
    js("action('pause')")
    primed()
    js("action('pause')")
    primed(1, 3)
    invoke(page, 'audio_only', enabled=True)
    primed()
    invoke(page, 'audio_only', enabled=False)
    primed(1, 3)
    js('addPane(channels[4])')
    assert len(invoke(page, 'multi_status')) == 1 and not cache()['planned']
    js('exitMulti()')
    primed(1, 3)
    print('PASS: filters, wrap, single direction, pause, audio-only and multi-view', flush=True)

    start = int(time.time())-3600
    js("t=>play(channels[2],0,{start:t,end:t+300,manual:true,title:'Replay'})", start)
    playing(480)
    primed()
    time.sleep(1.25)
    assert not cache()['planned']
    js("play(channels[1])")
    playing()
    primed(0, 2)
    assert js('channels[2].routes') == 2
    js('play(channels[2],1)')
    assert not playing()['neighbors']['hit'] and srv.requests[-1][0] == '/alternate.m3u8'
    primed(1, 3)
    switch(-1, 1, True)
    primed(0, 2)
    js('Promise.all([switchChannel(1),switchChannel(1),switchChannel(1)])')
    playing()
    assert js('current') == ids[4]
    primed(3, 0)
    switch(1, 0, True)
    primed(4, 1)
    print('PASS: replay isolation, route identity, rapid keys, wrap-around', flush=True)

    mode('off')
    primed()
    # Verify the network stopped too, not just the displayed standby count.
    time.sleep(.6)
    with srv.lock:
        before = srv.segments.copy()
    time.sleep(5)
    with srv.lock:
        assert set(srv.segments - before) == {'0'}, 'hidden streams still fetching after opt-out'
    srv.blocked = '/ch1.m3u8'
    mode('both')
    wait(lambda: srv.rejected and cache()['ready'] == [ids[4]] and not cache()['loading'])
    rejects = srv.rejected
    time.sleep(1.8)
    assert srv.rejected == rejects and playing()['playback']['phase'] == 'playing'
    srv.blocked = None
    switch(1, 1, False)
    primed(0, 2)
    previous = status()['session']
    assert invoke(page, 'import_text', text=playlist) == 5
    js('sourceAdded(5)')
    assert cache()['mode'] == 'off' and not cache()['planned'] and status()['session'] == previous
    js('id=>switchSource(id)', source)
    primed(0, 2)
    js("action('stop')")
    primed()
    invoke(page, 'sync_neighbors', session=previous, sourceId=source, current=ids[1], ids=[ids[0], ids[2]])
    time.sleep(.9)
    assert not cache()['planned'] and status()['playback']['phase'] == 'idle'
    assert not srv.calls, 'no standby caption, guide or translation requests'
    print('PASS: failure fallback, no retry storm, source budget, stop and stale requests', flush=True)
    return dict(sha256=PROOF, metric='switchChannel to playing and selected host visible, local rolling HLS, ms',
                cold_ms=cold, both_ms=warm, cold_median_ms=median(cold), both_median_ms=median(warm))


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    with portable(playback_only=True) as folder, station(folder) as server, app(folder) as page:
        result = exercise(page, server)
    (OUT/'auto-neighbors.json').write_text(json.dumps(result, indent=2), encoding='utf8')
    print('PASS automatic switching (median ms):', result['cold_median_ms'], 'vs', result['both_median_ms'])
