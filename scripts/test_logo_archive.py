"""Restart the real app offline and exercise one-click, time-selected replay."""
import os
import time
from urllib.parse import urlsplit, parse_qs

from regression_desktop import Fixture, PROOF, app, invoke, portable, seek, station, wait


class Provider(Fixture):
    def do_GET(self):
        srv = self.server
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        if url.path == '/logo.png' and srv.offline:
            srv.calls.append('logo')
            return self.send_error(503)
        if 'playseek' in query and url.path in srv.blocked:
            srv.requests.append((url.path, query['playseek'][0], query.get('quality'),
                                 self.headers.get('X-Playback-Test')))
            return self.send_error(404)
        super().do_GET()


def ready(page):
    wait(lambda: page.evaluate("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))


def logos(page):
    wait(lambda: page.evaluate("""[...document.querySelectorAll('.channel-avatar img')]
        .filter(i=>i.complete && i.naturalWidth===32).length===2 && !logoJobs"""))


def exercise(page, srv):
    js = page.evaluate
    status = lambda: invoke(page, 'status')
    def picture(width):
        def decoded():
            p = status()['playback']
            return p['phase'] == 'playing' and p['width'] == width and p['position'] > .35
        wait(decoded, 15)
        wait(lambda: js('!pendingTune && activePlayback'))

    js('play(channels[0])')
    picture(320)
    def replay(blocked, paths, success=True, *, plain=False):
        # Returning to live deliberately resets the date and start time.
        js('openGuide(channels[0].id)')
        assert not js("$('replay-tvod').checked")
        js("$('guide-date').value=$('guide-days').children[1].title;renderGuide()")
        start = js("new Date($('guide-date').value+'T08:30:00').getTime()/1000")
        marker = seek(start, start + 1800)
        srv.expected.add(marker)
        js("$('replay-time').value='08:30';$('replay-duration').value='30'")
        srv.blocked = set(blocked)
        before = status()['session']['generation']
        n = len(srv.requests)
        js("$('replay-start').click()")
        wait(lambda: status()['session']['generation'] > before)
        if success:
            picture(480)
            assert js('activeReplay.manual && !activeReplay.tvod && activeReplay.start') == start
        else:
            wait(lambda: status()['playback']['phase'] == 'failed' and js('!activePlayback'))
            time.sleep(.6)
            assert not status()['playback']['ended'] and js('!!activeReplay')
        assert status()['session']['generation'] == before + 1
        requests = srv.requests[n:]
        assert [v[0] for v in requests] == paths, [v[0] for v in requests]
        expected = (marker, None, None) if plain else (marker, ['hd'], 'regression')
        assert all(v[1:] == expected for v in requests)
        assert 'neighbors' not in status()

    one, two = '/PLTV/sz.m3u8', '/TVOD/sz.m3u8'
    three, four = '/PLTV/backup.m3u8', '/TVOD/backup.m3u8'
    replay([one], [one, two])
    print('PASS: one click, failed PLTV -> TVOD, original interval, headers and real archive decoding', flush=True)
    js("$('return-live').click()")
    picture(320)
    assert srv.requests[-1][:2] == (one, '')
    replay([], [one])
    replay([one, two], [one, two, three])
    replay([one, two, three, four], [one, two, three, four], False)
    print('PASS: live return, first-choice success, alternate line, bounded exhaustion without live fallback', flush=True)
    # A single bare PLTV HLS URL: no alternate line, query or custom headers.
    playlist = f'#EXTM3U\n#EXTINF:-1,深圳卫视\n{srv.base}{one}'
    assert invoke(page, 'import_text', text=playlist) == 1
    js('sourceAdded(1)')
    replay([one], [one, two], plain=True)
    print('PASS: single plain PLTV path with no guide, no headers and no alternate', flush=True)


def main():
    with portable(playback_only=True) as folder, station(folder) as srv:
        srv.offline, srv.blocked = False, set()
        srv.RequestHandlerClass = Provider
        playlist = '#EXTM3U\n' + '\n'.join(
            f'#EXTINF:-1 tvg-logo="{srv.base}/logo.png",{name}\n{srv.base}/PLTV/{line}.m3u8?quality=hd'
            for name, line in [('深圳卫视', 'sz'), ('深圳卫视', 'backup'), ('对照台', 'control')])
        profile = dict(name='Local fixture', kind='clipboard', text=playlist, logos=True,
                       catchup_days=7, extra='X-Playback-Test: regression')
        with app(folder) as page:
            ready(page)
            assert invoke(page, 'save_source', profile=profile) == 2
            page.evaluate('sourceAdded(2)')
            logos(page)
            assert srv.calls.count('logo') == 1
        files = list((folder/'data'/'logos').glob('*.logo'))
        assert len(files) == 1 and b'PNG' not in files[0].read_bytes()[:8]
        srv.offline = True
        with app(folder) as page:
            ready(page)
            logos(page)
            assert srv.calls.count('logo') == 1
            print('PASS: shared logo fetched once, zero new logo requests after real process restart', flush=True)
            original = page.evaluate('catalogSource')
            exercise(page, srv)
            page.evaluate('source=>switchSource(source)', original)
            logos(page)
            assert srv.calls.count('logo') == 1
        old = time.time() - 8 * 86400
        os.utime(files[0], (old, old))
        with app(folder) as page:
            ready(page)
            logos(page)
            assert srv.calls.count('logo') == 2
        files[0].write_bytes(b'corrupt')
        srv.offline = False
        with app(folder) as page:
            ready(page)
            logos(page)
            assert srv.calls.count('logo') == 3 and files[0].stat().st_size > 7
        print('PASS: stale offline fallback and corrupt file repaired; executable', PROOF, flush=True)


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    main()
