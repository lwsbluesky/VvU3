"""Real player with a local HTTP proxy and TV station; no external media or credentials."""
from hashlib import sha256
import time
from urllib.parse import urlsplit

from regression_desktop import Fixture, app, invoke, portable, station, wait


class Provider(Fixture):
    def do_GET(self):
        srv = self.server
        url = urlsplit(self.path)
        # One loopback fixture plays both roles. Absolute-form requests go to
        # the mock proxy, origin-form requests to the local station.
        if url.hostname and url.hostname != 'station.example.test':
            if url.hostname == '127.0.0.1':
                srv.leaks += 1
            return self.send_error(502)
        if url.path == '/list.m3u':
            return self.reply(srv.playlist.encode(), 'audio/x-mpegurl')
        if url.path.startswith(('/live', '/subscription/live')):
            srv.segments.append((url.path.startswith('/subscription/'), url.hostname))
            return super().do_GET()
        curl = bool(self.headers.get('Accept-Encoding'))
        srv.opens.append((url.path, url.hostname, curl, url.query, self.headers.get('X-TV-Test')))
        if url.path == '/denied.m3u8':
            return self.send_error(403)
        # Simulate transport failure *before* any HTTP status, not a 4xx.
        if url.path == '/offline.ts' or (curl and url.path in ['/subscription/channel.m3u8', '/slow.ts']):
            return self.connection.close()
        if url.path.endswith('.ts'):
            return self.reply(srv.stream, 'video/mp2t')
        return super().do_GET()


def ready(page):
    wait(lambda: page.evaluate("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))


def tune(page, index):
    status = lambda: invoke(page, 'status')
    generation = status()['session']['generation']
    page.evaluate('i=>play(channels[i])', index)

    def result():
        data = status()
        assert data['session']['generation'] == generation + 1
        p = data['playback']
        if p['phase'] == 'failed' or (p['phase'] == 'playing' and p['width'] == 320 and p['position'] > .25):
            return p
    return wait(result, 15)


def exercise(folder, *, installed=False):
    # Keep installed-mode settings out of the real Windows profile as well.
    profile_env = {'LOCALAPPDATA': str(folder/'test-local')} if installed else {}
    with station(folder) as srv:
        srv.RequestHandlerClass = Provider
        srv.opens, srv.segments, srv.leaks = [], [], 0
        srv.stream = b''.join(srv.files[f'live{i}.ts'] for i in range(6))
        remote = 'station.example.test'
        srv.playlist = f'#EXTM3U\n#EXTINF:-1,Test HLS\nhttp://{remote}/subscription/channel.m3u8?quality=hd'
        local = folder/'本地 IPTV.m3u'
        local.write_text('#EXTM3U\n' + '\n'.join(
            f'#EXTINF:-1,{name}\n{srv.base}/{path}?quality=hd' for name, path in [
                ('Local HLS', 'local.m3u8'), ('Local TS', 'direct.ts'), ('Delayed', 'slow.ts'),
                ('Denied', 'denied.m3u8'), ('Unavailable', 'offline.ts'), ('Normal', 'normal.m3u8')]), 'utf8')
        profile = dict(kind='file', name='Local IPTV', url=str(local), extra='X-TV-Test: fixture')
        env = dict(HTTP_PROXY=srv.base, HTTPS_PROXY=srv.base, ALL_PROXY=srv.base, NO_PROXY='')
        with app(folder, env_overrides=env | profile_env) as page:
            ready(page)
            assert invoke(page, 'status')['portable'] != installed
            subscription = dict(kind='url', name='Gary (fixture)', url=f'http://{remote}/list.m3u',
                                extra='X-TV-Test: fixture')
            assert invoke(page, 'save_source', profile=subscription) == 1
            page.evaluate('sourceAdded(1)')
            hls = tune(page, 0)
            assert invoke(page, 'save_source', profile=profile) == 6
            page.evaluate('sourceAdded(6)')
            lan = [tune(page, i) for i in (0, 1)]
            print('Subscription, local HLS/TS:', [(p['phase'], p['error']) for p in [hls, *lan]],
                  'LAN requests at proxy:', srv.leaks, flush=True)
            proxied = [host for public, host in srv.segments if public]
            direct = [host for public, host in srv.segments if not public]
            assert hls['phase'] == 'playing' and 'FFmpeg' in hls['transport'] and proxied and set(proxied) == {remote}
            assert all(p['phase'] == 'playing' for p in lan) and srv.leaks == 0
            assert direct and set(direct) == {None}
            assert srv.opens == [(path, host, curl, 'quality=hd', 'fixture') for path, host, curl in [
                ('/subscription/channel.m3u8', remote, True), ('/subscription/channel.m3u8', remote, False),
                ('/local.m3u8', None, False), ('/direct.ts', None, False)]], srv.opens
            print('PASS: subscription preserved proxy, headers and query; LAN bypassed proxy including segments', flush=True)

        srv.opens.clear()
        with app(folder, env_overrides=dict.fromkeys(env, '') | profile_env) as page:
            ready(page)
            assert tune(page, 2)['phase'] == 'playing'
            normal = tune(page, 5)
            assert normal['phase'] == 'playing' and 'cURL' in normal['transport']
            denied = tune(page, 3)
            assert denied['phase'] == 'failed' and '403' in denied['error'] and 'quality' not in denied['error']
            display = page.evaluate("s=>{renderDiagnostics(s);return $('diagnostics').textContent}", invoke(page, 'status'))
            assert '403' in display and '取流方式' in display and 'quality' not in display
            failed = tune(page, 4)
            assert failed['phase'] == 'failed' and '-13' in failed['error'] and 'quality' not in failed['error']
            time.sleep(.5)
            assert [(path, curl) for path, _, curl, _, _ in srv.opens] == [
                ('/slow.ts', True), ('/slow.ts', False), ('/normal.m3u8', True),
                ('/denied.m3u8', True), ('/offline.ts', True), ('/offline.ts', False)], srv.opens
            assert all(o[3:] == ('quality=hd', 'fixture') for o in srv.opens)
            print('PASS: TS recovered once; next channel reset, 403 not retried, offline bounded, diagnostics safe')
            print('Executable SHA-256:', sha256((folder/'VvU3.exe').read_bytes()).hexdigest())


if __name__ == '__main__':
    with portable(playback_only=True) as folder:
        exercise(folder)
