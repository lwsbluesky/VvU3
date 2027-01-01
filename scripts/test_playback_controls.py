"""Exercise both toolbars and four native players using only local synthetic HLS."""
from regression_desktop import PROOF, app, invoke, portable, station
from test_mouse_playback import bounds, mouse, u, until, windows
from test_floating_window import client, video_covers


def exercise(page, srv):
    js = page.evaluate
    cmd = lambda name, **kw: invoke(page, name, **kw)
    main = until('test window', lambda: windows(page.pid, 'Tauri Window'))[0]
    hosts = lambda: windows(page.pid, 'VvU3.Video', main)
    status = lambda: cmd('status')
    extras = lambda: cmd('multi_status')

    def click(selector):
        # After Esc the WebView and the native windows resize asynchronously.
        # Recalculate the hit point and every host's bounds on each attempt.
        def exposed():
            x, y, scale = js('''s=>{
              const el=document.querySelector(s),r=el.getBoundingClientRect();
              const x=r.left+r.width/2,y=r.top+r.height/2;
              if(!r.width||!r.height||!el.contains(document.elementFromPoint(x,y)))throw Error('obstructed '+s);
              return [x,y,devicePixelRatio];
            }''', selector)
            x0, y0 = client(main)[:2]
            px, py = x0+round(x*scale), y0+round(y*scale)
            for host in hosts():
                left, top, right, bottom = bounds(host)
                if left <= px < right and top <= py < bottom and video_covers(host, px-left, py-top):
                    return None
            return x, y
        x, y = until('native video blocks '+selector, exposed)
        for kind in ['mousePressed', 'mouseReleased']:
            page.send('Input.dispatchMouseEvent', type=kind, button='left', x=x, y=y, clickCount=1)

    def key(name, code, vk):
        for kind in ['keyDown', 'keyUp']:
            page.send('Input.dispatchKeyEvent', type=kind, key=name, code=code, windowsVirtualKeyCode=vk)

    def level(id, value):
        js('''([id,v])=>{const el=$(id);el.value=v;for(const type of ['input','change'])el.dispatchEvent(new Event(type));}''', [id, value])

    def audio(muted, volume):
        def matches():
            p = status()['playback']
            return p['muted']==muted and round(p['volume'])==volume and js('''([m,v])=>
              ['mute','view-mute'].every(id=>$(id).getAttribute('aria-pressed')===String(m)
                &&$(id).getAttribute('aria-label')===(m?'恢复声音':'静音')
                &&getComputedStyle($(id).querySelector('.sound-cross')).display!=='none'===m
                &&getComputedStyle($(id).querySelector('.sound-waves')).display==='none'===m)
              &&['volume','view-volume'].every(id=>Number($(id).value)===v)''', [muted,volume])
        until(f'audio mismatch: muted={muted}, level={volume}', matches)
        assert all(p['playback']['muted'] for p in extras())

    def selected(index):
        until('wrong active pane', lambda: js('''i=>!pendingTune && current===channels[i].id
            && lastStatus?.session.generation===session.generation
            && lastStatus.playback.phase==='playing' && !isLoading''', index), 8)
        if extras():
            assert js('''surface.querySelectorAll('.video-cell.selected').length===1 &&
                Number(primaryCell.dataset.videoId)===lastStatus.videoId &&
                $('pane-main-title').textContent===channelIndex.get(current).name''')
        assert cmd('get_catalog')['current']==js('current')

    def drawer():
        js('revealViewControls()');click('#view-channels')
        def placed():
            if not js('''channelsOpen && $('channel-sidebar').offsetWidth>0 && $('view-channels').getAttribute('aria-expanded')==='true' '''):
                return False
            left, top, right, bottom = client(main)
            sidebar = js("Math.floor($('channel-sidebar').getBoundingClientRect().right*devicePixelRatio)")
            video = bounds(hosts()[0])
            return video[0] >= left + sidebar and video[1:] == (top, right, bottom)
        until('channel list did not move native video aside', placed)

    until('startup', lambda: js("!isLoading && performance.getEntriesByName('catalog-ready').length"))
    assert cmd('import_text', text='\n'.join(f'Fixture {i},{srv.base}/channel{i}.m3u8' for i in range(1,7)))==6
    js('loadCatalog()')
    level('volume', 37);audio(False,37)
    click('#mute');audio(True,37)
    click('.channel-row');selected(0);audio(True,37)
    click('#mute');audio(False,37)
    key('m','KeyM',77);audio(True,37)
    level('volume', 44);audio(False,44)
    level('volume', 0);audio(True,0)
    click('#mute');audio(False,44)
    print('PASS startup mute, icon states, keyboard, slider unmute and zero restore')
    click('#fullscreen')
    try:
        until('fullscreen', lambda: js('cinema && !windowBusy && !viewControls.hidden') and bounds(hosts()[0])==client(main))
    except AssertionError:
        print('Fullscreen client, videos, CSS viewport and scale:', client(main),
              [bounds(h) for h in hosts()], js('[innerWidth, innerHeight, devicePixelRatio, primarySlot.getBoundingClientRect().toJSON()]'))
        raise
    assert js("$('view-favorite').getAttribute('aria-pressed')==='false' && Math.abs($('view-favorite').getBoundingClientRect().right-$('view-mute').getBoundingClientRect().left)<9 && innerWidth-$('view-close').getBoundingClientRect().right<24 && $('view-close').getBoundingClientRect().right<=innerWidth && $('view-close').getBoundingClientRect().top<24 && !$('view-close').hidden")
    click('#view-favorite')
    until('fullscreen favourite not saved', lambda: js("$('view-favorite').getAttribute('aria-pressed')==='true' && channels[0].favorite && !!document.querySelector('.channel-row .star.on')") and cmd('get_catalog')['channels'][0]['favorite'])
    print('PASS fullscreen favourite, native hit test, sidebar and saved state')
    click('#view-mute');audio(True,44)
    click('#view-mute');audio(False,44)
    level('view-volume', 26);audio(False,26)
    drawer()
    js("$('search').value='Fixture 2';$('search').dispatchEvent(new Event('input'))")
    assert js('filtered.length===1')
    click('.channel-row');selected(1)
    until('switch must stay in fullscreen',lambda: not js('channelsOpen') and cmd('window_mode')['fullscreen'] and bounds(hosts()[0])==client(main))
    js('revealViewControls()')
    assert js("$('view-favorite').getAttribute('aria-pressed')==='false' && channels[0].favorite && !channels[1].favorite")
    drawer();click('#close-channels')
    until('close just the list',lambda:js('!channelsOpen && cinema'))
    drawer();key('Escape','Escape',27)
    until('fullscreen exit',lambda:js('!channelsOpen && !cinema && !windowBusy'))
    assert js("$('view-favorite').hidden")
    audio(False,26)
    print('PASS fullscreen audio, native hit testing, searchable list, tune, Esc and close')
    js("$('search').value='';filterChannels();")
    for count, i in enumerate([0,2,3], start=2):
        click('#multi-pick')
        until('picker must be exposed',lambda:not hosts() and js("$('multi-dialog').open"))
        click(f'#multi-channels button:nth-child({i+1})')
        until('add from multi picker',lambda:len(hosts())==count and not js("$('multi-dialog').open"),8)
    until('four channels',lambda:len(hosts())==4 and all(p['playback']['position']>0 for p in extras()), 10)
    grid=sorted(hosts(),key=u.GetDlgCtrlID)
    before={h:bounds(h) for h in grid}
    click('#mute');audio(True,26)
    mouse(grid[3]);selected(3);audio(True,26)
    click('#mute');audio(False,26)
    mouse(grid[1]);mouse(grid[2]);mouse(grid[0]);mouse(grid[2])
    until('all quick selections', lambda:status()['videoId']==u.GetDlgCtrlID(grid[2]))
    js('paneWork.then(()=>true)');selected(2);audio(False,26)
    assert {h:bounds(h) for h in grid}==before
    assert len({*before.values()})==4
    clip=js("[...surface.querySelectorAll('.pane-heading')].some(h=>h.scrollWidth>h.clientWidth)")
    assert not clip, 'clipped multi controls'
    print('PASS four independent native hosts, mute and volume follow rapid selection, positions unchanged')
    click('#pane-fullscreen')
    until('only selected player visible',lambda:hosts()==[grid[2]] and js('cinema && !windowBusy'))
    drawer();click('.channel-row:nth-child(4)');selected(3)
    until('switch to another open stream',lambda: hosts()==[grid[3]] and bounds(grid[3])==client(main))
    assert len(extras())==3 and not js('channelsOpen')
    audio(False,26)
    key('Escape','Escape',27)
    until('grid after fullscreen',lambda:js('!cinema && !windowBusy') and len(hosts())==4 and {h:bounds(h) for h in grid}==before)
    click('#pane-zoom');until('zoom',lambda:hosts()==[grid[3]])
    key('Escape','Escape',27)
    until('grid after zoom',lambda:len(hosts())==4 and not js('zoomed'))
    print('PASS direct solo fullscreen, switch to existing player, return to grid, Esc from zoom')
    first=extras()[0]
    try:
        cmd('multi_focus',index=first['index'],videoId=u.GetDlgCtrlID(grid[3]))
    except ValueError as error:
        assert '画面已更换' in str(error)
    else:
        raise AssertionError('stale pane promoted')
    click('.secondary-cell .pane-select');until('header select',lambda:status()['videoId']==first['videoId'])
    js('paneWork.then(()=>true)');audio(False,26)
    for count in [3,2,1]:
        click('.secondary-cell .pane-close')
        until('remove inactive player',lambda:len(hosts())==count and js('extraPanes.length')==count-1)
    assert js("!surface.classList.contains('multi') && !zoomed && !primaryCell.classList.contains('selected')")
    print('PASS reject stale click, select by button, remove three panes and return to single layout')


if __name__=='__main__':
    print('binary',PROOF,flush=True)
    with portable() as folder,station(folder) as srv,app(folder) as page:
        exercise(page,srv)
