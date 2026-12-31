"""Exercise live browsing, a source-less XMLTV fallback and slow translation.
Only synthetic HLS and loopback services; no saved profiles or AI credentials.
"""
import time
import json
from regression_desktop import app, portable, station, Fixture, invoke, wait


class Services(Fixture):
    def do_GET(self):
        if self.path == '/guide.xml.gz':
            self.server.guide_headers.append(self.headers.get('X-Source-Only'))
            time.sleep(.6)
        try:
            return super().do_GET()
        except (ConnectionResetError, BrokenPipeError):
            # Closing the isolated app may cancel a delayed guide request.
            return

    def do_POST(self):
        if self.path != '/translate':
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        assert body['messages'][-1]['content'] == 'Fixture words'
        self.server.sent += 1
        time.sleep(2.65)
        return self.reply(json.dumps({'choices': [{'message': {'content': '本地译文'}}]}).encode(), 'application/json')


def run():
    with portable() as folder, station(folder, speech=True) as server:
        server.RequestHandlerClass = Services
        server.sent = 0
        server.guide_headers = []
        with app(folder) as page:
            js = page.evaluate
            cmd = lambda name, **kw: invoke(page, name, **kw)
            wait(lambda: js("!document.body.classList.contains('booting')"))
            cfg = cmd('get_settings')
            cfg.update(epg_url=server.base+'/guide.xml.gz', asr_mode='online',
                       asr_endpoint=server.base+'/asr', asr_model='local', translate_subtitles=True,
                       ai_endpoint=server.base+'/translate', ai_model='fixture')
            cmd('save_settings', settings=cfg)
            a = dict(kind='url', name='A', url=server.base+'/list.m3u', subtitles=True, catchup_days=7)
            b = dict(kind='clipboard', name='B', text='#EXTM3U\n#EXTINF:-1 tvg-id="news",新闻甲\n'+server.base+'/PLTV/first.m3u8',
                     extra='X-Source-Only: local', subtitles=False, catchup_days=7)
            cmd('save_source', profile=a)
            js('sourceAdded(5)'); first = js('catalogSource')
            js("action('mute')"); js('play(channels[0],1)')
            wait(lambda: cmd('status')['playback']['phase']=='playing')
            wait(lambda: cmd('caption_status')['enabled'])
            js('addPane(channels[1])')
            wait(lambda: cmd('multi_status')[0]['playback']['width']==320)
            before = cmd('status')
            cmd('save_source', profile=b); js('sourceAdded(1)'); second = js('catalogSource')
            assert second != first and js('!current && activePlayback && subtitleWanted && extraPanes.length===1')
            js('openGuide(channels[0].id)')
            wait(lambda: js("channels[0].now==='当前新闻'"))
            wait(lambda: cmd('caption_status')['translation']=='本地译文', 15)
            after = cmd('status')
            assert after['captions']['enabled'] and after['profileSubtitles'] and after['playback']['muted']
            assert after['session']==before['session'] and after['playback']['position']>before['playback']['position']
            assert js("$('route').value==='1' && $('empty-player').hidden && !current && watching.source!==catalogSource")
            assert all(h is None for h in server.guide_headers)
            g = cmd('get_guide', id=js('channels[0].id'))
            assert g['source']==second and any(r['replay'] for r in g['programmes'])
            future = next(r for r in g['programmes'] if r['start']>g['now'])
            js("day=>{$('guide-date').value=day;return renderGuide()}", js('t=>dateKey(t)',future['start']))
            js("$('guide-rows').querySelector('.reserve').click()")
            wait(lambda: len(cmd('programme_reservations'))==1)
            assert cmd('programme_reservations')[0]['source']==second
            js("$('guide-days').children[1].click()")
            wait(lambda: js("$('guide-rows').textContent.includes('观看回看')"))
            print('PASS source activation: XMLTV fallback, no source headers, replay, booking, continuous audio/video and captions',flush=True)
            js("action('pause')"); js('id=>switchSource(id)', first)
            assert cmd('status')['playback']['paused'] and js('current===channels[0].id && extraPanes.length===1')
            js("action('pause')"); js('id=>switchSource(id)', second)
            assert cmd('status')['session']==before['session']
            js('play(channels[0])'); wait(lambda: cmd('status')['playback']['phase']=='playing')
            assert not cmd('status')['profileSubtitles'] and not cmd('caption_status')['enabled']
            assert cmd('status')['session']!=before['session']
            wait(lambda: js("channels[0]?.now==='当前新闻'"))
            js("action('stop')")
            assert not cmd('status')['profileSubtitles']
            print('PASS pause, switch back, real retune and stop apply the new subtitle policy',flush=True)
        n = len(server.guide_headers)
        with app(folder) as page:
            wait(lambda: len(server.guide_headers)>n and page.evaluate("channels[0]?.now==='当前新闻'"))
            assert server.guide_headers[-1] is None
            print('PASS startup automatically fetches the global XMLTV for a replay source')


if __name__ == '__main__':
    run()
