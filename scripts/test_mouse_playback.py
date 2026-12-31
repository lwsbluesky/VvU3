"""Windows release regression; only post messages to an isolated fixture process."""
import ctypes as c
from ctypes import wintypes as w
import threading
import time
from unittest.mock import patch
from regression_desktop import Fixture, PROOF, app, invoke, portable, station

u = c.windll.user32
u.SetProcessDpiAwarenessContext(c.c_void_p(-4))
callback = c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)


class GuiInfo(c.Structure):
    _fields_ = [('size', w.DWORD), ('flags', w.DWORD)] + [
        (k, w.HWND) for k in ('active', 'focus', 'capture', 'menu', 'move', 'caret')
    ] + [('rect', w.RECT)]


def info(hwnd):
    result = GuiInfo()
    result.size = c.sizeof(result)
    assert u.GetGUIThreadInfo(u.GetWindowThreadProcessId(hwnd, None), c.byref(result))
    return result


def windows(pid, name, parent=None):
    matches = []
    def visit(hwnd, _):
        owner = w.DWORD()
        u.GetWindowThreadProcessId(hwnd, c.byref(owner))
        label = c.create_unicode_buffer(128)
        u.GetClassNameW(hwnd, label, len(label))
        if owner.value == pid and name == label.value and u.IsWindowVisible(hwnd):
            matches.append(hwnd)
        return True
    if parent:
        u.EnumChildWindows(parent, callback(visit), 0)
    else:
        u.EnumWindows(callback(visit), 0)
    return matches


def until(reason, fn, seconds=3):
    start = time.perf_counter()
    while time.perf_counter() - start < seconds:
        result = fn()
        if result:
            return result
        time.sleep(.02)
    raise AssertionError(reason)


def bounds(hwnd):
    rect = w.RECT()
    assert u.GetWindowRect(hwnd, c.byref(rect))
    return rect.left, rect.top, rect.right, rect.bottom


def mouse(hwnd, double=False):
    # Windows sends this sequence to classes with CS_DBLCLKS on a double click.
    assert u.GetClassLongW(hwnd, -26) & 8
    assert u.IsWindowEnabled(hwnd)
    x, y, right, bottom = bounds(hwnd)
    assert right - x > 50 and bottom - y > 50
    local = (32 << 16) | 32
    screen = ((y + 32) << 16) | ((x + 32) & 65535)
    assert u.SendMessageW(hwnd, 0x84, 0, screen) == 1, 'video must hit HTCLIENT'
    for msg in ([0x201, 0x202, 0x203, 0x202] if double else [0x201, 0x202]):
        assert u.PostMessageW(hwnd, msg, int(msg != 0x202), local)


def exercise(page, srv, gate):
    js = page.evaluate
    cmd = lambda name, **args: invoke(page, name, **args)
    main = until('main window', lambda: windows(page.pid, 'Tauri Window'))[0]
    hosts = lambda: windows(page.pid, 'VvU3.Video', main)
    mascot = "isLoading && getComputedStyle(primarySlot.querySelector('.brand-animation')).display!=='none'"
    until('first panel was not dismissed', lambda: js("performance.getEntriesByName('native-visible').length"))
    assert js(mascot), 'startup animation was hidden behind the native panel'
    assert not windows(page.pid, 'VvU3.StartView', main)
    until('startup animation did not end', lambda: not js('isLoading'))
    print('PASS startup mascot visible after native handoff, then dismissed')
    assert cmd('import_text', text=f'Fast,{srv.base}/live.m3u8\nSlow,{srv.base}/delayed.m3u8\nCold,{srv.base}/first.m3u8') == 3
    js('loadCatalog()')
    js('''window.transitions=[];window.observeWait=new MutationObserver(()=>{
      if(isLoading)transitions.push(performance.now()-window.tuneStarted);
    });observeWait.observe(primarySlot,{attributeFilter:['aria-busy']});''')
    def click(selector, button='left', count=1):
        x, y = js('''selector=>{
          const el=document.querySelector(selector),r=el.getBoundingClientRect();
          const x=r.left+r.width/2,y=r.top+r.height/2;
          if(!el.contains(document.elementFromPoint(x,y)))throw Error('control obstructed');
          return [x,y];
        }''',selector)
        for n in range(1,count+1):
            for kind in ['mousePressed','mouseReleased']:
                page.send('Input.dispatchMouseEvent',type=kind,button=button,x=x,y=y,clickCount=n)
    def tune(index):
        js('i=>{transitions.length=0;window.tuneStarted=performance.now();document.querySelectorAll(".channel-row")[i].click()}', index)
    def ready():
        return js('!pendingTune && !isLoading && activePlayback && lastStatus?.session?.generation===session.generation && lastStatus?.playback?.phase==="playing" && lastStatus.playback.width===320') and hosts()
    # The first tune also initializes libmpv and GPU output. It can legitimately
    # take over one second. Check the deadline separately, then exercise a real
    # fast channel change with the initialized decoder (no animation allowed).
    tune(2)
    host = until('native video did not start', ready, 9)[0]
    cold = js('transitions.slice()')
    assert len(cold)<=1 and all(t>=1000 for t in cold), cold
    assert js('current===channels[2].id')
    print('PASS first playback, no early loading indicator; shown at ms', cold)
    tune(0)
    until('warm fast tune', lambda: ready() and js('current===channels[0].id') and hosts()==[host], 8)
    time.sleep(1.1)
    assert js('transitions.length') == 0, 'unexpected flash on fast tune'
    print('PASS fast switch without animation')
    def responsive():
        start = time.perf_counter()
        click('#diagnostics-open')
        until('dialog did not expose WebView', lambda: not hosts() and js("$('diagnostics-dialog').open"), 1.5)
        click('#diagnostics-dialog [data-close]')
        until('video did not return', lambda: hosts() and not js("$('diagnostics-dialog').open"), 1.5)
        assert not info(main).capture, 'mouse still captured after a click'
        assert not cmd('window_mode')['fullscreen']
        return round(1000*(time.perf_counter()-start))
    times=[]
    for _ in range(4):
        mouse(host)
        times.append(responsive())
    print('PASS single clicks + dialog open/close, round trip ms', times)
    for selector,button in [('#import-open','left'),('.channel-row','right')] * 2:
        click(selector,button)
        until('menu not owned by the test window', lambda: info(main).menu == main)
        assert u.PostMessageW(main, 0x001F, 0, 0)  # WM_CANCELMODE
        until('menu did not release input', lambda: not info(main).menu and not js('menuOpen'))
        times.append(responsive())
    assert max(times)<1500, times
    # Keyboard activation has no usable pointer. Check the native popup against
    # the actual focused row in screen pixels, not just a JS menu callback.
    xy = js("""(()=>{
      const row=document.querySelector('.channel-row');row.focus();
      const r=row.getBoundingClientRect();
      return [r.left+r.width/2,r.bottom].map(v=>Math.round(v*devicePixelRatio));
    })()""")
    anchor = w.POINT(*xy)
    assert u.ClientToScreen(main, c.byref(anchor))
    for kind in ['keyDown', 'keyUp']:
        page.send('Input.dispatchKeyEvent', type=kind, key='F10', code='F10',
                  windowsVirtualKeyCode=121, modifiers=8)
    until('keyboard menu owner', lambda: info(main).menu == main)
    try:
        def at_anchor():
            for popup in windows(page.pid, '#32768'):
                left, top, right, bottom = bounds(popup)
                if left-8 <= anchor.x <= right+8 and top-8 <= anchor.y <= bottom+8:
                    return True
            return False
        until('keyboard menu not anchored to focused row', at_anchor)
    finally:
        assert u.PostMessageW(main, 0x001F, 0, 0)
    until('keyboard menu did not release input', lambda: not info(main).menu and not js('menuOpen'))
    print('PASS Shift+F10 opens a native popup at the focused row')
    print('PASS repeated native menus, no retained capture, next operations ms', times[4:])
    click('#import-open')
    until('source menu', lambda: info(main).menu==main)
    # Select the last item (blank configuration). No clipboard or file access.
    popup=until('visible source popup',lambda:windows(page.pid,'#32768'))[0]
    time.sleep(.15)
    for key in (0x26,0x0D):
        assert u.PostMessageW(popup,0x100,key,1)
        assert u.PostMessageW(popup,0x101,key,0xc0000001)
        time.sleep(.17)
    until('menu selection',lambda: js("sourceDialog.open && $('source-kind').value==='blank'"))
    click('#source-dialog [data-dismiss]')
    until('post-selection', lambda:hosts() and not js('sourceDialog.open'))
    print('PASS native menu selection and WebView mouse dismissal')
    original = bounds(main)
    original_video = bounds(host)
    def fullscreen(enabled):
        mouse(host, True)
        until('fullscreen did not toggle', lambda: cmd('window_mode')['fullscreen']==enabled and js('cinema')==enabled)
    fullscreen(True)
    until('native fullscreen layout', lambda: bounds(host)==bounds(main))
    fullscreen(False)
    # The frame is restored before the WebView posts its new child layout.
    # Do not inject another click at a stale full-screen coordinate.
    until('window or video bounds not restored', lambda: bounds(main)==original and bounds(host)==original_video)
    print('PASS native double-click in and out, original window bounds restored')
    fullscreen(True)
    tune(1)
    try:
        until('slow tune mascot was not visible in fullscreen', lambda:js(mascot) and not hosts(), 4)
        first=js('transitions[0]')
        assert 1000 < first < 2000, first
        print('PASS slow switch first visible ms', round(first))
        click('#primary-slot',count=2)
        until('double click on uncovered waiting area', lambda: not cmd('window_mode')['fullscreen'] and not js('cinema'))
        assert js(mascot)
    finally:
        gate.set()
    until('slow tune did not recover', ready, 8)
    assert bounds(main)==original
    assert not info(main).capture
    print('PASS double-click while waiting, video and input restored')
    gate.clear()
    tune(1)
    time.sleep(.65)
    tune(0)
    gate.set()
    until('quick re-tune',ready,8)
    time.sleep(1.1)
    assert js('transitions.length')==0
    print('PASS rapid slow-to-fast switch cancels previous deadline')
    js("call('multi_add',{id:channels[1].id}).then(refreshMulti)")
    until('secondary native video',lambda:len(hosts())==2 and cmd('multi_status')[0]['playback']['position']>0,6)
    second = next(h for h in hosts() if h!=host)
    positions = {h:bounds(h) for h in hosts()}
    assert cmd('multi_status')[0]['playback']['muted']
    def selected(h):
        return (cmd('status')['videoId']==u.GetDlgCtrlID(h) and
                js("Number(surface.querySelector('.video-cell.selected').dataset.videoId)")==u.GetDlgCtrlID(h))
    mouse(second)
    until('native selection',lambda:selected(second) and js('current===channels[1].id'))
    assert not cmd('status')['playback']['muted'] and cmd('multi_status')[0]['playback']['muted']
    assert {h:bounds(h) for h in hosts()}==positions
    assert not js('zoomed || cinema')
    mouse(host)
    until('select first',lambda:selected(host))
    print('PASS native single clicks switch audible pane without swapping positions')
    mouse(second,True)
    until('first double click should enlarge only',lambda:hosts()==[second] and selected(second) and js('zoomed && !cinema'))
    assert bounds(second)[2]-bounds(second)[0] > positions[second][2]-positions[second][0]
    mouse(second,True)
    until('second double click fullscreen',lambda:cmd('window_mode')['fullscreen'] and js('cinema') and bounds(second)==bounds(main))
    assert hosts()==[second]
    mouse(second,True)
    until('restore enlarged pane',lambda:not cmd('window_mode')['fullscreen'] and js('!cinema && zoomed && !windowBusy'))
    click('#pane-zoom')
    until('restore grid',lambda:{h:bounds(h) for h in hosts()}==positions)
    click('.pane-enlarge')
    until('enlarge via button',lambda:hosts()==[host] and selected(host))
    click('#pane-zoom')
    until('show both',lambda:len(hosts())==2)
    click('.pane-close')
    until('secondary close',lambda:hosts()==[host] and js('!surface.classList.contains("multi") && !zoomed'))
    print('PASS double-click selection, enlargement, solo fullscreen, return, toolbar, close')


def main():
    print('binary',PROOF,flush=True)
    gate=threading.Event()
    normal=Fixture.do_GET
    def delayed(request):
        if request.path.startswith('/delayed.m3u8'):
            gate.wait(8)
        normal(request)
    with patch.object(Fixture,'do_GET',delayed),portable() as folder,station(folder) as srv,app(folder) as page:
        exercise(page,srv,gate)

if __name__=='__main__':
    main()
