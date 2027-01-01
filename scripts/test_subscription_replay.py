"""Opt-in, authorized IPTV playback. Never emit source addresses or media logs."""
import os
import time
from urllib.parse import urlsplit

from regression_desktop import PROOF, app, invoke, portable, wait


def run():
    location = os.environ.pop('IPTV_QA_LIST')
    channel = os.environ.pop('IPTV_QA_CHANNEL')
    guide = os.environ.pop('IPTV_QA_GUIDE', '')
    ua = os.environ.pop('IPTV_QA_UA', '')
    kind = 'url' if urlsplit(location).scheme in ('https', 'http') else 'file'
    with portable(playback_only=True) as folder, app(folder) as page:
        js = page.evaluate
        wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
        js("action('mute')")
        if guide:
            cfg = invoke(page, 'get_settings')
            invoke(page, 'save_settings', settings={**cfg, 'epg_url': guide})
        profile = dict(kind=kind, name='IPTV', url=location, ua=ua, logos=False,
                       subtitles=False, catchup_days=7)
        count = invoke(page, 'save_source', profile=profile)
        js('n=>sourceAdded(n)', count)
        assert js("name=>channels.find(c=>c.name===name)?.replay", channel)
        print('PASS: imported authorized playlist, replay detected', flush=True)

        def picture():
            wait(lambda: js("videoReady() && lastStatus.playback.width>0 && lastStatus.playback.position>.35"), 28)
            p = invoke(page, 'status')['playback']
            wait(lambda: invoke(page, 'status')['playback']['position'] > p['position'] + .35)
            print('Decoded', p['width'], 'x', p['height'], 'duration', round(p['duration'], 1), flush=True)
            return p

        js("name=>play(channels.find(c=>c.name===name))", channel)
        picture()
        wait(lambda: js("!$('replay-controls').hidden"))
        if guide:
            wait(lambda: js("!!document.querySelector('#guide-rows .programme')"), 40)
            if not js("!!document.querySelector('#guide-rows .programme button.primary')"):
                js("$('guide-days').children[1].click()")
                wait(lambda: js("!!document.querySelector('#guide-rows .programme button.primary')"))
            js("Array.from(document.querySelectorAll('#guide-rows .programme button.primary')).at(-1).click()")
            wait(lambda: js("!pendingTune && activeReplay && !activeReplay.manual"))
            expected = js("activeReplay.end-activeReplay.start")
            assert abs(picture()['duration'] - expected) < 5
            print('PASS: programme row plays the requested duration', flush=True)

        start = (int(time.time()) // 60 - 65) * 60
        js("t=>{$('guide-date').value=dateKey(t);return renderGuide()}", start)
        js("""t=>{$('replay-time').value=guideTime(t);$('replay-duration').value='30';
            $('replay-start').click()}""", start)
        wait(lambda: js("t=>!pendingTune && activeReplay?.manual && activeReplay.start===t", start))
        assert abs(picture()['duration'] - 1800) < 5
        js("$('return-live').click()")
        wait(lambda: js("!pendingTune && !activeReplay"))
        picture()
        js("action('stop')")
        print('PASS: 30-minute manual archive and live return, binary', PROOF, flush=True)


if __name__ == '__main__':
    import win32api, win32con, win32service
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    if not win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME).startswith('VvuQA-'):
        raise SystemExit('Use regression_background.py on an isolated desktop')
    run()
