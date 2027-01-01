"""Real release, isolated portable data, synthetic local EPG and native HLS players."""
from datetime import datetime, timezone
import gzip
import time

from regression_desktop import PROOF, app, invoke, portable, station, wait
from test_floating_window import video_covers
from test_mouse_playback import bounds, until, windows


def schedule(server):
    now = int(time.time())
    start = now + 76
    rows = [('news', now-86400, now-85800, '昨日回看'),
            ('news', now-1800, now+1800, '一小时节目'),
            ('news', now+1800, now+3600, '稍后播出'),
            ('manual', now-120, now+9, '短节目'),
            ('manual', now+9, start, '中间节目'),
            ('manual', start, start+600, '预约目标')]
    def stamp(t):
        return datetime.fromtimestamp(t, timezone.utc).strftime('%Y%m%d%H%M%S +0000')
    xml = '<tv><channel id="news"><display-name>新闻甲</display-name></channel>'
    xml += '<channel id="manual"><display-name>手动乙</display-name></channel>'
    for channel, a, b, title in rows:
        xml += f'<programme channel="{channel}" start="{stamp(a)}" stop="{stamp(b)}"><title>{title}</title></programme>'
    server.xml = gzip.compress((xml+'</tv>').encode())
    return start


def run(folder, srv):
    with app(folder) as page:
        js = page.evaluate
        cmd = lambda name, **kw: invoke(page, name, **kw)
        wait(lambda: js("performance.getEntriesByName('catalog-ready').length && !isLoading"))
        start = schedule(srv)
        # Import text twice: both profiles will deliberately have the same channel IDs.
        assert cmd('import_text', text=srv.playlist)==5
        assert cmd('refresh_guide') == 6
        js('Promise.all([loadSources(),loadCatalog()])')
        original_source = js('catalogSource')
        js("document.querySelector('.channel-row').click()")
        wait(lambda: js("activePlayback && !pendingTune && lastStatus?.playback.phase==='playing' && document.querySelector('.current strong')?.textContent==='一小时节目'"))
        value = js("$('programme-progress').value")
        assert .499 <= value < .51, value
        assert js("$('programme-progress').offsetWidth>200 && $('programme-progress').getBoundingClientRect().bottom<=$('message').getBoundingClientRect().top")
        js("$('guide-days').children[1].click()")
        wait(lambda: js("$('guide-rows').innerText.includes('昨日回看')"))
        assert js("$('programme-progress').value>=.499")
        js("document.querySelector('.channel-row').click()")
        wait(lambda: js("$('guide-date').value===dateKey(Date.now()/1000) && document.querySelector('.current strong')?.textContent==='一小时节目'"))
        print('PASS live progress', round(100*value, 2), '%, and live re-selection resets yesterday without reopening')

        js("document.querySelectorAll('.channel-row')[1].click()")
        wait(lambda: js("!pendingTune && document.querySelector('.current strong')?.textContent==='短节目'"))
        wait(lambda: js("document.querySelector('.current strong')?.textContent==='中间节目' && $('info-title').textContent==='中间节目'"), 13)
        assert js("[...document.querySelectorAll('.programme')].some(r=>r.innerText.includes('短节目')&&r.querySelector('button').textContent==='观看回看')")
        assert js("$('programme-progress').value<.15")
        print('PASS live to replay boundary, current title and progress updated automatically')

        js("t=>{$('guide-date').value=dateKey(t);return renderGuide()}", start)
        target = "[...document.querySelectorAll('.programme')].find(r=>r.textContent.includes('预约目标')).querySelector('button')"
        for count in (1, 0, 1):
            js(target+'.click()')
            wait(lambda: js('reservations.length') == count)
            assert js(target+'.textContent') == ('取消预约' if count else '预约')
        assert '预约目标'.encode() not in (folder/'data/reservations.json').read_bytes()
        js("document.querySelector('.channel-row').click()")
        wait(lambda: js("current===channels[0].id&&!pendingTune"))
        assert js("$('programme-notices').hidden") and time.time() < start-60
        js('toggleFullscreen()')
        wait(lambda: js("cinema && !$('programme-notices').hidden"), 14)
        lead = start-time.time()
        assert 57 <= lead <= 60, lead
        assert js("current===channels[0].id && $('programme-notices').children.length===1")
        main = windows(page.pid, 'Tauri Window')[0]
        host = windows(page.pid, 'VvU3.Video', main)[0]
        js('revealViewControls()')
        def center(selector):
            return js('''s=>{const el=document.querySelector(s),r=el.getBoundingClientRect();
              const x=r.left+r.width/2,y=r.top+r.height/2;
              if(!el.contains(document.elementFromPoint(x,y)))throw Error('obstructed');
              return [x,y,devicePixelRatio]}''', selector)
        x, y, scale = center('.programme-notice button')
        assert x > js('innerWidth')/2 and y < 100
        for px, py, ratio in [(x,y,scale),center('#exit-cinema')]:
            until('native overlay occluded', lambda: not video_covers(host,round(px*ratio),round(py*ratio)))
        left, top, right, bottom = bounds(host)
        assert video_covers(host,(right-left)//2,(bottom-top)//2)
        for action in ['mousePressed','mouseReleased']:
            page.send('Input.dispatchMouseEvent', type=action, button='left', x=x, y=y, clickCount=1)
        wait(lambda: js("current===channels[1].id && !activeReplay && $('programme-notices').hidden && !reservations.length && lastStatus.session.generation===session.generation && lastStatus.playback.phase==='playing'"))
        assert srv.requests[-1][:2] == ('/PLTV/manual.m3u8','')
        until('overlay clipping not restored', lambda: video_covers(host,round(x*scale),round(y*scale)))
        print('PASS reservation, cancellation, T-%.1fs notice, native fullscreen hit testing and live jump' % lead)
        js('toggleFullscreen()');wait(lambda: js('!cinema'))
        for i in [0, 2, 3]:
            js('i=>addPane(channels[i])', i)
        wait(lambda: len([v for v in cmd('multi_status') if v['playback']['width']==320])==3)
        js('paneTask(()=>selectPane(extraPanes[0].videoId))');js('setZoom(true)')
        assert js("current===channels[0].id && zoomed && $('multi-exit').offsetWidth>0")
        before=cmd('status');requests=len(srv.requests)
        js("$('multi-exit').click()")
        wait(lambda: js("!zoomed && !extraPanes.length && $('multi-exit').hidden && !surface.classList.contains('multi')"))
        after=cmd('status')
        assert not cmd('multi_status') and before['videoId']==after['videoId'] and before['session']==after['session']
        assert after['playback']['phase']=='playing' and len(srv.requests)==requests
        wait(lambda: len(windows(page.pid,'VvU3.Video',main))==1)
        print('PASS exit four-way zoom closes three native players without reconnecting the selected channel')

        # Persist another booking, then activate a different profile with the same IDs.
        js("t=>{$('guide-date').value=dateKey(t);return renderGuide()}", start+1724)
        js("document.querySelector('.reserve').click()")
        wait(lambda: js('reservations.length===1'))
        assert cmd('import_text', text=srv.playlist)==5
    with app(folder) as page:
        js=page.evaluate
        wait(lambda: js('reservations.length===1 && !!catalogSource && sourceData?.selected===catalogSource'))
        assert js('reservations[0].source!==catalogSource && channelIndex.has(reservations[0].id)')
        js("showProgrammeNotices(reservations[0].start-60);document.querySelector('.programme-notice button').click()")
        # Switching sources clears the old catalog before the async load. The
        # old and new rows have identical IDs; require the new owner as well.
        wait(lambda: js('''source=>catalogSource===source && channels.length>0 &&
            current===channels[0].id && !reservations.length && videoReady()''', original_source))
        assert js('catalogSource')==original_source
        print('PASS encrypted persistence on restart and cross-source click with duplicate channel IDs')


if __name__=='__main__':
    print('binary', PROOF, flush=True)
    with portable() as folder, station(folder) as srv:
        run(folder, srv)
