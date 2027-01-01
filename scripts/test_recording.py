"""Record the synthetic feed, then decode video frames and audible PCM from disk."""
from array import array
from collections import Counter
import subprocess
import threading
import time

from regression_desktop import Fixture, app, expect_error, invoke, portable, station, wait
from test_floating_window import client, video_covers
from test_live_controls import RollingHls
from test_mouse_playback import bounds, u, windows


class RecordingStation(Fixture):
    def do_GET(self):
        if self.path == '/subtitled.mp4':
            return self.reply(self.server.movie, 'video/mp4')
        if self.path.endswith('.ts'):
            self.server.segments.append(self.path)
        return super().do_GET()


def check_file(path, minimum=1, maximum=20):
    def decode(*args):
        return subprocess.check_output(['ffmpeg', '-nostdin', '-v', 'error', '-xerror', '-i', str(path),
                                        *args, 'pipe:1'], timeout=20)
    video = decode('-map', '0:v:0', '-vf', 'scale=32:18', '-pix_fmt', 'gray', '-f', 'rawvideo')
    audio = array('h', decode('-map', '0:a:0', '-ar', '16000', '-ac', '1', '-f', 's16le'))
    frame = 32 * 18
    assert minimum <= len(video)/(frame*15) <= maximum and video[:frame] != video[-frame:], len(video)
    assert minimum <= len(audio)/16000 <= maximum and max(map(abs, audio)) > 300, len(audio)
    assert abs(len(video)/(frame*15) - len(audio)/16000) < 2.2, 'audio/video lengths diverged'
    print('PASS decoded moving video and audible sound:', len(video)//frame, 'frames,',
          round(len(audio)/16000, 2), 's audio', flush=True)


def exercise(folder, server, page):
    js = page.evaluate
    command = lambda name, **args: invoke(page, name, **args)
    state = lambda: command('status')
    playing = lambda: js("videoReady() && !$('record-video').disabled")
    default = folder/'data/recordings'
    path = folder/'自选 录像'/'节目'
    files = lambda: sorted(path.glob('*.mkv'))
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]

    def exposed(control):
        # DOM visibility alone cannot detect a native child covering a badge.
        x, y, ratio = js('''id=>{
            const r=$(id).getBoundingClientRect();
            return [r.left+r.width/2,r.top+r.height/2,devicePixelRatio];
        }''', control)
        left, top = client(main)[:2]
        x, y = left + round(x*ratio), top + round(y*ratio)
        hosts = windows(page.pid, 'VvU3.Video', main)
        if not hosts:
            return False
        l, t, r, b = bounds(hosts[0])
        return not (l <= x < r and t <= y < b and video_covers(hosts[0], x-l, y-t))

    wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
    assert js("$('record-video').disabled")
    cfg = command('get_settings')
    assert cfg['recording_dir'] == '' and cfg['default_recording_dir'] == str(default)
    for bad in ['relative', str(folder/'vvu3.exe')]:
        expect_error(lambda: command('save_settings', settings={**cfg, 'recording_dir': bad}), '录像目录')
    js("openSettings()")
    assert js("$('setting-recording_dir').placeholder") == str(default)
    js("dir=>{$('setting-recording_dir').value=dir;$('settings-save').click()}", str(path))
    wait(lambda: js("!$('settings-dialog').open"))
    assert command('get_settings')['recording_dir'] == str(path) and path.is_dir()
    playlist = f'A,{server.base}/a.m3u8\nB,{server.base}/b.m3u8\nC,{server.base}/subtitled.mp4'
    assert command('import_text', text=playlist+f'\nD,{server.base}/ch0.m3u8') == 4
    js('sourceAdded(4).then(()=>play(channels[0]))')
    wait(playing)
    js("action('mute')")
    session = state()['session']
    assert state()['playback']['muted']
    # A 36 s file served at LAN speed must not be read in full at startup.
    time.sleep(.7)
    assert 1 <= len(server.segments) < 12, server.segments
    opens = len(server.requests)
    assert js("""$('record-indicator').hidden && $('record-notice').hidden &&
        getComputedStyle($('record-video'),'::before').backgroundColor==='rgb(187, 193, 203)'""")
    js("$('record-video').click()")
    wait(lambda: js("['record-video','view-record'].every(id=>$(id).getAttribute('aria-pressed')==='true')"))
    expect_error(lambda: command('control', session=session, action='record-start', value=0), '正在录制')
    assert len(files()) == 1
    wait(lambda: js("!$('record-indicator').hidden"))
    assert js("$('record-notice').hidden") and not state()['playback']['recording_message']
    assert not default.exists()
    assert js("""(()=>{
        const badge=$('record-indicator'),r=badge.getBoundingClientRect(),v=primarySlot.getBoundingClientRect();
        return r.top>=v.top && r.top<v.top+30 && v.right-r.right<30 &&
            getComputedStyle(badge,'::before').backgroundColor==='rgb(255, 54, 72)';
    })()""")
    wait(lambda: exposed('record-indicator'))
    wait(lambda: state()['playback']['recording_seconds'] >= 3)
    assert len(server.requests) == opens
    js("toggleFullscreen().then(()=>revealViewControls())")
    wait(lambda: js("cinema && $('view-record').offsetWidth>0"))
    wait(lambda: exposed('record-indicator'))
    js("hideViewControls()")
    assert js("$('record-notice').hidden && !$('record-indicator').hidden")
    wait(lambda: exposed('record-indicator'))
    js("revealViewControls()")
    js("$('view-record').click()")
    wait(lambda: js("!recordingBusy && $('recordings').title.includes('录像已保存')"))
    assert js("$('record-indicator').hidden && !$('record-notice').hidden")
    assert js("$('record-message').textContent") == '录像已保存'
    assert str(path) not in js("$('recordings').title")
    wait(lambda: exposed('record-open'))
    js('toggleFullscreen()')
    assert state()['session'] == session and not state()['playback']['recording']
    first = files()[0]
    saved = first.stat().st_size
    check_file(first, minimum=2, maximum=7)
    # Keyboard entry, switch and a stale callback must leave the new session alone.
    page.send('Input.dispatchKeyEvent', type='keyDown', key='r', code='KeyR', windowsVirtualKeyCode=82)
    page.send('Input.dispatchKeyEvent', type='keyUp', key='r', code='KeyR', windowsVirtualKeyCode=82)
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
    assert js("$('record-notice').hidden")
    js('play(channels[1])')
    wait(playing)
    assert not state()['playback']['recording']
    expect_error(lambda: command('control', session=session, action='record-start', value=0), '会话')
    assert len(files()) == 2 and first.stat().st_size == saved
    check_file(files()[1])
    # Speech capture must yield its dump slot without disabling the user's
    # preference. Exercise continuous writes beyond the initial 8 s of data.
    cfg = command('get_settings')
    cfg.update(asr_mode='online', asr_endpoint=server.base+'/asr', asr_model='fixture',
               translate_subtitles=False, skip_target_language=False)
    command('save_settings', settings=cfg)
    js("setCaptions(true)")
    wait(lambda: '/asr' in server.calls, 12)
    js('toggleRecording()')
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
    count = server.calls.count('/asr')
    wait(lambda: state()['playback']['recording_seconds'] >= 13, 16)
    assert server.calls.count('/asr') == count
    js("action('pause')")
    wait(lambda: state()['playback']['paused'] and not state()['playback']['recording'])
    check_file(files()[2], minimum=12)
    js("action('pause')")
    wait(lambda: server.calls.count('/asr') > count, 12)
    js("setCaptions(false)")
    print('PASS continuous recording, pause closes file, speech resumes', flush=True)
    # Both cases used to leave an unusable MKV. A selected MP4 text track
    # rejects the header, and the 16 s GOP exceeds the 8 s initial prefetch.
    js("play(channels[2])")
    wait(playing)
    js("setCaptions(true)")
    wait(lambda: command('caption_status')['original'] == 'Test line')
    js("toggleRecording()")
    wait(lambda: js("!$('record-indicator').hidden"))
    assert '字幕轨' in js("$('record-message').textContent")
    assert str(path) not in js("$('record-message').textContent")
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
    js("toggleRecording()")
    wait(lambda: not state()['playback']['recording'])
    check_file(files()[3], maximum=20.1)
    wait(lambda: command('caption_status')['original'] == 'Test line')
    js("setCaptions(false)")
    print('PASS long GOP, MP4 subtitle suspension and restoration', flush=True)
    js("play(channels[0])")
    wait(playing)
    js("$('listen-only').click()")
    wait(lambda: state()['audioOnly'])
    expect_error(lambda: command('control', session=state()['session'], action='record-start', value=0), '画面和声音')
    assert len(files()) == 4
    js("$('listen-only').click()")
    wait(lambda: not state()['audioOnly'] and playing())
    # Close the window while recording a real-time sliding live playlist.
    server.segments, server.payload, server.lock = Counter(), Counter(), threading.Lock()
    server.count = sum(k.startswith('live') and k.endswith('.ts') for k in server.files)
    server.start = time.monotonic()
    server.RequestHandlerClass = RollingHls
    js("play(channels[3])")
    wait(playing)
    js("$('float-window').click()")
    wait(lambda: js('floating && !windowBusy'))
    js("revealViewControls();$('view-record').click()")
    wait(lambda: js("!$('record-indicator').hidden && $('record-notice').hidden"))
    wait(lambda: exposed('record-indicator'))
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
    js("void call('close_player')")
    wait(lambda: not u.IsWindow(main))
    assert len(files()) == 5
    check_file(files()[4])
    print('PASS prefetch bound, mute, fullscreen, no extra open, switch, stale session, audio-only and close')


if __name__ == '__main__':
    with portable() as folder, station(folder, speech=True) as server:
        (folder/'text.srt').write_text('1\n00:00:00,100 --> 00:00:19,000\nTest line\n')
        subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
                        'testsrc2=size=320x180:rate=15', '-f', 'lavfi', '-i', 'sine=sample_rate=48000',
                        '-i', 'text.srt', '-t', '20', '-c:v', 'libx264', '-preset', 'ultrafast',
                        '-g', '240', '-c:a', 'aac', '-c:s', 'mov_text', '-movflags', '+faststart',
                        'movie.mp4'], cwd=folder, check=True, timeout=20)
        server.movie = (folder/'movie.mp4').read_bytes()
        server.segments = []
        server.RequestHandlerClass = RecordingStation
        with app(folder) as page:
            exercise(folder, server, page)
        with app(folder) as page:
            wait(lambda: page.evaluate("!document.body.classList.contains('booting')"))
            page.evaluate('openSettings()')
            page.evaluate("$('recording-browse').click()")
            picker = wait(lambda: windows(page.pid, '#32770'))[0]
            assert u.PostMessageW(picker, 0x0010, 0, 0)  # WM_CLOSE cancels the native folder dialog.
            wait(lambda: page.evaluate("!$('recording-browse').disabled"))
            assert page.evaluate("$('setting-recording_dir').value") == str(folder/'自选 录像'/'节目')
            page.evaluate("$('recording-reset').click();$('settings-save').click()")
            wait(lambda: page.evaluate("!$('settings-dialog').open"))
            assert invoke(page, 'get_settings')['recording_dir'] == ''
            print('PASS custom recording directory restored on restart, preserved on cancel and reset to default')
