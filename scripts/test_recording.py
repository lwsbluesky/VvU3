"""Record the synthetic feed, then decode video frames and audible PCM from disk."""
from array import array
import subprocess
import time

from regression_desktop import Fixture, app, expect_error, invoke, portable, station, wait
from test_mouse_playback import u, windows


class RecordingStation(Fixture):
    def do_GET(self):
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
    print('PASS decoded moving video and audible sound:', len(video)//frame, 'frames,',
          round(len(audio)/16000, 2), 's audio', flush=True)


def exercise(folder, server, page):
    js = page.evaluate
    command = lambda name, **args: invoke(page, name, **args)
    state = lambda: command('status')
    playing = lambda: js("videoReady() && !$('record-video').disabled")
    path = folder/'data/recordings'
    files = lambda: sorted(path.glob('*.mkv'))
    main = wait(lambda: windows(page.pid, 'Tauri Window'))[0]
    wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
    assert js("$('record-video').disabled")
    assert command('import_text', text=f'A,{server.base}/a.m3u8\nB,{server.base}/b.m3u8') == 2
    js('sourceAdded(2).then(()=>play(channels[0]))')
    wait(playing)
    js("action('mute')")
    session = state()['session']
    assert state()['playback']['muted']
    # A 36 s file served at LAN speed must not be read in full at startup.
    time.sleep(.7)
    assert 1 <= len(server.segments) < 12, server.segments
    opens = len(server.requests)
    js("$('record-video').click()")
    wait(lambda: js("['record-video','view-record'].every(id=>$(id).getAttribute('aria-pressed')==='true')"))
    expect_error(lambda: command('control', session=session, action='record-start', value=0), '正在录制')
    assert len(files()) == 1
    wait(lambda: state()['playback']['recording_seconds'] >= 3)
    assert len(server.requests) == opens
    js("toggleFullscreen().then(()=>revealViewControls())")
    wait(lambda: js("cinema && $('view-record').offsetWidth>0"))
    js("$('view-record').click()")
    wait(lambda: js("!recordingBusy && $('recordings').title.includes('录像已保存')"))
    js('toggleFullscreen()')
    assert state()['session'] == session and not state()['playback']['recording']
    first = files()[0]
    saved = first.stat().st_size
    check_file(first, minimum=2, maximum=7)
    # Keyboard entry, switch and a stale callback must leave the new session alone.
    page.send('Input.dispatchKeyEvent', type='keyDown', key='r', code='KeyR', windowsVirtualKeyCode=82)
    page.send('Input.dispatchKeyEvent', type='keyUp', key='r', code='KeyR', windowsVirtualKeyCode=82)
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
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
    js("play(channels[0])")
    wait(playing)
    js("$('listen-only').click()")
    wait(lambda: state()['audioOnly'])
    expect_error(lambda: command('control', session=state()['session'], action='record-start', value=0), '画面和声音')
    assert len(files()) == 3
    js("$('listen-only').click()")
    wait(lambda: not state()['audioOnly'] and playing())
    wait(lambda: state()['playback']['width'] == 320)
    js('toggleRecording()')
    wait(lambda: state()['playback']['recording_seconds'] >= 2)
    js("void call('close_player')")
    wait(lambda: not u.IsWindow(main))
    assert len(files()) == 4
    check_file(files()[3])
    print('PASS prefetch bound, mute, fullscreen, no extra open, switch, stale session, audio-only and close')


if __name__ == '__main__':
    with portable() as folder, station(folder, speech=True) as server:
        server.segments = []
        server.RequestHandlerClass = RecordingStation
        with app(folder) as page:
            exercise(folder, server, page)
