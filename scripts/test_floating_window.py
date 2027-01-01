"""Verify floating playback in a disposable Windows release with local HLS."""
import ctypes as c
from ctypes import wintypes as w

from regression_desktop import PROOF, app, invoke, portable, station
from test_mouse_playback import bounds, info, mouse, u, until, windows


def client(hwnd):
    r = w.RECT()
    assert u.GetClientRect(hwnd, c.byref(r))
    u.MapWindowPoints(hwnd, None, c.byref(r), 2)
    return r.left, r.top, r.right, r.bottom


def drag(main, video):
    # Send client-relative mouse messages only to the test video. Avoid
    # moving the user's real cursor or dragging any other desktop window.
    point = lambda x, y: (y << 16) | x
    x, y, _, _ = bounds(main)
    assert u.PostMessageW(video, 0x201, 1, point(150, 100))  # down
    assert u.PostMessageW(video, 0x200, 1, point(75, 50))    # move
    assert u.PostMessageW(video, 0x202, 0, point(150, 100))  # up
    until('video drag', lambda: bounds(main)[:2] == (x-75, y-50) and not info(main).capture)
    assert bounds(video) == client(main)


def video_covers(video, x, y):
    # A WebView-only click could pass even if the native video covered the button.
    gdi = c.windll.gdi32
    gdi.CreateRectRgn.restype = w.HRGN
    region = w.HRGN(gdi.CreateRectRgn(0, 0, 0, 0))
    assert region
    try:
        return not u.GetWindowRgn(video, region) or bool(gdi.PtInRegion(region, x, y))
    finally:
        gdi.DeleteObject(region)


def exercise(page, srv):
    js = page.evaluate
    main = until('main window', lambda: windows(page.pid, 'Tauri Window'))[0]
    mode = lambda: invoke(page, 'window_mode')
    status = lambda: invoke(page, 'status')
    topmost = lambda: bool(u.GetWindowLongW(main, -20) & 8)  # GWL_EXSTYLE / WS_EX_TOPMOST
    hosts = lambda: windows(page.pid, 'VvU3.Video', main)

    def click(control):
        x, y = js('''id=>{
            const el=$(id),r=el.getBoundingClientRect(),x=r.left+r.width/2,y=r.top+r.height/2;
            if(!r.width||!el.contains(document.elementFromPoint(x,y)))throw Error('obstructed: '+id);
            return [x,y];
        }''', control)
        for kind in ['mousePressed', 'mouseReleased']:
            page.send('Input.dispatchMouseEvent', type=kind, button='left', x=x, y=y, clickCount=1)

    def key(name, code):
        for kind in ['keyDown', 'keyUp']:
            page.send('Input.dispatchKeyEvent', type=kind, key=name, code=name, windowsVirtualKeyCode=code)

    def enter(control='float-window'):
        click(control)
        until('floating view', lambda: js('floating && cinema && !windowBusy'))
        assert mode() == dict(floating=True, fullscreen=False, maximized=False, decorated=False, alwaysOnTop=True)
        until('native floating window topmost style',topmost)
        assert js('''['.sidebar','#guide-panel','.topbar','.transport','#view-pin','#view-floating','#view-subtitles']
            .every(s=>!document.querySelector(s).getBoundingClientRect().width)''')
        until('small viewport', lambda: js('innerWidth<=482 && innerHeight<=272'))
        assert js('Math.abs(innerWidth/innerHeight-16/9)<.02 && innerWidth>=319')
        assert js('!viewControls.hidden && viewControls.scrollWidth<=innerWidth')

    def restored(original, state):
        until('regular view', lambda: js('!floating && !cinema && !windowBusy'))
        assert mode() == state, mode()
        assert topmost() == state['alwaysOnTop']
        assert bounds(main) == original, (original, bounds(main))
        assert js("document.querySelector('.sidebar').offsetWidth && $('guide-panel').offsetWidth")

    until('startup', lambda: js("!isLoading && performance.getEntriesByName('catalog-ready').length"))
    original, state = bounds(main), mode()
    enter()
    assert js("$('view-favorite').hidden")
    click('exit-cinema')
    restored(original, state)
    print('PASS idle small window and restore button')
    invoke(page, 'import_text', text=f'Fixture,{srv.base}/live.m3u8')
    js('loadCatalog().then(()=>play(channels[0]))')
    until('video playback', lambda: status()['playback']['position'] > .3 and hosts(), 10)
    video = hosts()[0]
    before = status()
    enter()
    until('video fills floating client', lambda: bounds(video) == client(main))
    until('playback continues', lambda: status()['playback']['position'] > before['playback']['position']+.25)
    assert status()['session'] == before['session'] and hosts() == [video]
    button = js('''(()=>{const r=$('exit-cinema').getBoundingClientRect();
        return [r.x+r.width/2,r.y+r.height/2].map(v=>Math.round(v*devicePixelRatio))})()''')
    until('native controls exposed', lambda: not video_covers(video, *button))
    close = js("""(()=>{const r=$('view-close').getBoundingClientRect();
      if(!r.width||r.right>innerWidth||innerWidth-r.right>10||r.top>10)throw Error('missing close button');
      return [r.x+r.width/2,r.y+r.height/2].map(v=>Math.round(v*devicePixelRatio))})()""")
    until('native close button exposed',lambda:not video_covers(video,*close))
    star = js("""(()=>{const r=$('view-favorite').getBoundingClientRect();
      if(!r.width||Math.abs(r.right-$('view-mute').getBoundingClientRect().left)>8||getComputedStyle($('view-favorite')).backgroundColor!=='rgba(0, 0, 0, 0)')throw Error('star not beside audio');
      return [r.x+r.width/2,r.y+r.height/2].map(v=>Math.round(v*devicePixelRatio))})()""")
    until('floating star obscured by native host',lambda:not video_covers(video,*star))
    for value in [True,False]:
        click('view-favorite')
        until('floating favourite state',lambda:js("$('view-favorite').getAttribute('aria-pressed')==='true'")==value and invoke(page,'get_catalog')['channels'][0]['favorite']==value)
    assert status()['session']==before['session']
    print('PASS floating favourite, remove favourite and same playback session')
    click('view-pause')
    until('pause', lambda: status()['playback']['paused'])
    click('view-pause')
    until('resume', lambda: not status()['playback']['paused'])
    # Auto-hide is suspended while the pointer is on an interactive control.
    page.send('Input.dispatchMouseEvent',type='mouseMoved',x=130,y=65)
    until('controls auto-hide', lambda: js("viewControls.hidden && $('view-favorite').hidden") and video_covers(video, *button) and video_covers(video,*star) and video_covers(video,*close), 5)
    assert bounds(video) == client(main)
    drag(main, video)
    assert topmost()
    js('revealViewControls()')
    click('exit-cinema')
    restored(original, state)
    assert status()['session'] == before['session']
    print('PASS native topmost style, same libmpv host/session, playback, overlay, drag and restore')

    click('pin-window')
    until('pin', topmost)
    # A native Z-order change can invalidate the framework's cached preference.
    # Only change our disposable player's own window; never move or activate it.
    until('pin settled', lambda: js('!windowBusy') and mode()['alwaysOnTop'])
    assert u.SetWindowPos(w.HWND(main), w.HWND(-2), 0, 0, 0, 0, 0x13)
    until('native unpin', lambda: not topmost())
    assert not mode()['alwaysOnTop'], 'window_mode returned a stale pin flag'
    click('pin-window')
    until('re-pin after external change', lambda: topmost() and mode()['alwaysOnTop'])
    print('PASS actual native pin state and re-pin after external unpin')
    click('picture-only')
    until('borderless', lambda: js('borderless && !windowBusy'))
    previous, pinned = bounds(main), mode()
    enter()
    mouse(video, True)
    restored(previous, pinned)
    click('picture-only')
    until('framed', lambda: js('!borderless && !windowBusy'))
    click('pin-window')
    until('unpin', lambda: not topmost())
    print('PASS double-click restores previously pinned borderless view')

    original = bounds(main)
    assert u.PostMessageW(main, 0x112, 0xf030, 0)  # SC_MAXIMIZE
    until('maximized', lambda: mode()['maximized'])
    previous, maximized = bounds(main), mode()
    enter()
    key('Escape', 27)
    restored(previous, maximized)
    assert u.PostMessageW(main, 0x112, 0xf120, 0)  # SC_RESTORE
    until('normal bounds', lambda: bounds(main) == original and not mode()['maximized'])
    print('PASS Esc restores maximized view and its original normal bounds')

    click('fullscreen')
    until('fullscreen', lambda: js('cinema && !windowBusy'))
    js('revealViewControls()')
    enter('view-floating')
    key('F11', 122)
    until('floating to fullscreen', lambda: js('!floating && cinema && !windowBusy') and mode()['fullscreen'])
    key('Escape', 27)
    restored(original, state)
    print('PASS fullscreen to small window, F11 and Esc without leaking topmost or size')
    enter()
    js('hideViewControls()')
    page.send('Input.dispatchMouseEvent',type='mouseMoved',x=130,y=40)
    until('mouse reveals close',lambda:js("!$('view-close').hidden && !viewControls.hidden"))
    click('view-close')
    until('close player from floating mode',lambda:not u.IsWindow(main))
    print('PASS pointer reveal and actual close, distinct from restore')


if __name__ == '__main__':
    print('binary', PROOF, flush=True)
    with portable() as folder, station(folder) as server, app(folder) as page:
        exercise(page, server)
