"""Isolated desktop regression. Only aggregate numbers leave the optional configured-media check."""
from regression_desktop import app, portable, station, wait, invoke, ROOT, PROOF
import json, shutil, sys, time

def measure(d, runs):
    stats=[]
    for i in range(runs):
        t=time.time_ns()/1e6
        with app(d) as page:
            js=page.evaluate
            wait(lambda:js("performance.getEntriesByName('native-visible').length && performance.getEntriesByName('catalog-ready').length && performance.getEntriesByName('first-contentful-paint').length"))
            timings=js('''t=>{
              const ms=n=>Math.round(performance.timeOrigin+performance.getEntriesByName(n)[0].startTime-t);
              return {native:Math.round(performance.getEntriesByName('native-visible')[0].detail-t),navigation:Math.round(performance.timeOrigin-t),paint:ms('first-contentful-paint'),catalog:ms('catalog-ready'),count:channels.length,rows:document.querySelectorAll('.channel-row').length,busy:primarySlot.classList.contains('waiting')};
            }''',t)
            assert not timings['count'] or timings['rows']
            wait(lambda:not js('isLoading'),2)
            stats.append(timings);print('launch (ms)',i+1,timings,flush=True)
    assert all(0 < row['native'] < 1000 for row in stats), 'Native view exceeded the 1 s budget'
    return stats

def configured(d):
    source=ROOT/'dist/VvU3-V2.0.0-Portable/data'
    for name in ['catalog.json','sources.json','guide.json']:
        assert 'protected' in json.loads((source/name).read_bytes())
        shutil.copy2(source/name,d/'data'/name)

def sample(d, indices):
    # Only test the isolated, encrypted copy. Never print titles, URLs or headers.
    with app(d) as page:
        js=page.evaluate
        count=wait(lambda:js("typeof channels!=='undefined' && channels.length"))
        assert indices and all(0 <= i < count for i in indices), 'Specify valid zero-based sample indices'
        failures=[]
        for i in indices:
            t=time.monotonic()
            js("async i=>{await play(channels[i]);await action('volume',0);return true;}", i)
            previous=None
            steps=0
            elapsed_video=0.0
            advanced=False
            phase='loading'
            width=height=0
            while time.monotonic()-t < 58:
                phase,width,height,pos,buffering,paused,visible=js("""(async()=>{
                    const p=(await call('status')).playback;
                    return [p.phase,p.width,p.height,p.position,p.buffering,p.paused,
                            activePlayback && !isLoading && $('empty-player').hidden];
                })()""")
                if phase=='failed':break
                now=time.monotonic()
                if phase=='playing' and width and height and visible and not buffering and not paused:
                    if previous is not None:
                        old_pos,old_time=previous
                        # A single jump from zero to the live timestamp is not playback.
                        delta=pos-old_pos
                        if 0 < delta <= (now-old_time)*1.5+.15:
                            steps+=1
                            elapsed_video+=delta
                            if steps>=3 and elapsed_video>=1.2:
                                advanced=True
                                break
                        else:
                            steps=0
                            elapsed_video=0.0
                    previous=(pos,now)
                else:
                    previous=None
                    steps=0
                    elapsed_video=0.0
                time.sleep(.4)
            print('sample',i+1,'seconds',round(time.monotonic()-t,2),phase,width,height,
                  'consecutive advances',steps,'video seconds',round(elapsed_video,2),'PASS' if advanced else 'FAIL',flush=True)
            if not advanced:failures.append(i+1)
            js("action('stop',0)")
        assert not failures, f'No advancing video: sample numbers {failures}'

def test_switch(d,s):
    with app(d) as page:
        js=page.evaluate
        def cmd(command,**args):return invoke(page,command,**args)
        profile=dict(name='A',kind='url',url=s.base+'/list.m3u',logos=True,subtitles=True,catchup_days=7,extra='X-Playback-Test: regression')
        settings=cmd('get_settings');settings['epg_url']=s.base+'/guide.xml.gz';cmd('save_settings',settings=settings)
        assert cmd('save_source',profile=profile)==5
        js('sourceAdded(5)');first=cmd('list_sources')['selected']
        wait(lambda:js("channels[0]?.now==='当前新闻'"))
        js('''(async()=>{const c=channels[0],g=await call('get_guide',{id:c.id});await openGuide(c.id);await play(c,1,g.programmes.find(p=>p.title==='昨日新闻'));})()''')
        wait(lambda:js("lastStatus?.playback?.width===480"),15)
        js("showGuide(false)")
        previous=s.calls.count('guide')
        profile2=dict(name='B',kind='clipboard',text='#EXTM3U\n#EXTINF:-1 tvg-id="news",新闻甲\n'+s.base+'/live.m3u8',logos=False,subtitles=True,catchup_days=0)
        assert cmd('save_source',profile=profile2)==1
        js('sourceAdded(1)');time.sleep(1.3)
        assert js("!current && activeReplay && activePlayback && !$('guide-channel').value && !$('guide-rows').children.length && !$('guide-days').children.length && !$('return-live').hidden && $('replay-controls').hidden && $('now-title').textContent.includes('昨日新闻')")
        assert cmd('status')['playback']['width']==480
        assert s.calls.count('guide')==previous
        js('openGuide(channels[0].id)')
        def cleared(page):
            cat=invoke(page,'get_catalog');c=cat['channels'][0];guide=invoke(page,'get_guide',id=c['id'])
            assert not c['now'] and not c['replay'] and not guide['matched'] and not guide['programmes'] and not guide['replayDays']
        cleared(page)
        js("$('return-live').click()")
        wait(lambda:js("!activeReplay && !current && activePlayback && lastStatus.playback.width===320"))
        assert cmd('get_catalog')['current'] is None
        cmd('select_source',id=first);js('sourceAdded(5)');wait(lambda:js("channels[0]?.now==='当前新闻'"))
        shutil.copy2(d/'data/guide.json', d/'guide-a.json')
        second=next(p['id'] for p in cmd('list_sources')['profiles'] if p['id']!=first)
        cmd('select_source',id=second);js('sourceAdded(1)');cleared(page)
    shutil.copy2(d/'guide-a.json',d/'data/guide.json')
    previous=s.calls.count('guide')
    with app(d) as page:
        wait(lambda:invoke(page,'status')['guideReady']);time.sleep(1)
        cleared(page);assert s.calls.count('guide')==previous
        assert invoke(page,'refresh_guide')==5
        wait(lambda:page.evaluate("channels[0]?.now==='当前新闻'"))
        print('PASS replay, hidden guide reset, same-name channel, switching back, mismatched restart cache, manual guide refresh')

if __name__=='__main__':
    print('binary',PROOF,flush=True)
    with portable() as folder:
        if '--configured' in sys.argv:
            configured(folder)
            if '--play' in sys.argv:sample(folder,list(map(int,sys.argv[sys.argv.index('--play')+1:])))
            else:measure(folder,5)
        elif '--empty' in sys.argv:measure(folder,3)
        else:
            with station(folder) as server:test_switch(folder,server)
