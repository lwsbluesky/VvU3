"""Hold a synthetic Portal lookup open to observe the old decoder during a switch."""
import json
import select
import time
import threading
from urllib.parse import parse_qs, urlsplit
from regression_desktop import Fixture, app, invoke, portable, station, wait

class DelayedPortal(Fixture):
    def do_GET(self):
        url=urlsplit(self.path)
        if url.path=='/slow.m3u8':
            self.server.pending.set()
            # No response headers yet. Confirm the previous HTTP connection
            # actually goes away, independently of the UI and decoder phase.
            until = time.monotonic() + 7
            while time.monotonic() < until and not self.server.release.is_set():
                if select.select([self.connection], [], [], .025)[0]:
                    try:
                        if self.connection.recv(1): continue
                    except (ConnectionResetError, ConnectionAbortedError):
                        pass
                    self.server.disconnected_at = time.monotonic()
                    self.server.disconnected.set()
                    return
            return self.reply(self.server.files['live.m3u8'], 'application/vnd.apple.mpegurl')
        if url.path!='/portal.php':return super().do_GET()
        params=parse_qs(url.query)
        action=params['action'][0]
        if action=='handshake': data={'token':'local-test'}
        elif action=='get_profile': data={}
        elif action=='get_all_channels':
            data={'data':[dict(id=i,name='Fixture '+str(i),cmd='item'+str(i)) for i in range(3)]}
        elif action=='create_link':
            item=params['cmd'][0]
            if item=='item1':
                self.server.pending.set()
                self.server.release.wait(7)
            data={'cmd':self.server.base+'/live.m3u8'} if item!='item2' else {}
        else: return self.send_error(400)
        self.reply(json.dumps({'js':data}).encode(),'application/json')

def run():
    with portable() as folder, station(folder) as server, app(folder) as page:
        server.RequestHandlerClass=DelayedPortal
        server.pending=threading.Event();server.release=threading.Event()
        js=page.evaluate
        cmd=lambda name,**kw:invoke(page,name,**kw)
        status=lambda:cmd('status')['playback']
        wait(lambda:js("!document.body.classList.contains('booting')"))
        cmd('save_source',profile=dict(kind='stalker',url=server.base,name='Local QA',mac='02:00:00:00:00:01'))
        js('loadCatalog()');js('play(channels[0])')
        wait(lambda:status()['phase']=='playing' and status()['position']>.4)
        js("action('volume',23)")
        start=time.monotonic()
        js('void attempt(()=>play(channels[1]))')
        try:
            assert server.pending.wait(3),'slow lookup never started'
            old=status()
            assert old['phase']=='idle', 'old decoder still active during lookup: '+old['phase']
            elapsed=time.monotonic()-start
            assert elapsed<1,elapsed
            time.sleep(.4)
            assert status()['phase']=='idle'
            js("action('mute')")
        finally: server.release.set()
        wait(lambda:status()['phase']=='playing' and js('current===channels[1].id'))
        assert status()['muted'] and round(status()['volume'])==23
        print('PASS old decoder idle after %.3fs while lookup blocked; mute and volume retained'%elapsed,flush=True)
        js('attempt(()=>play(channels[2]))')
        assert status()['phase']=='idle' and js('!pendingTune&&!activePlayback')
        js('play(channels[0])');wait(lambda:status()['phase']=='playing')
        server.pending.clear();server.release.clear()
        js('void attempt(()=>play(channels[1]))')
        try:
            assert server.pending.wait(3)
            js('play(channels[0])')
            wait(lambda:status()['phase']=='playing')
            session=cmd('status')['session']
        finally: server.release.set()
        time.sleep(.7)
        assert cmd('status')['session']==session and js('current===channels[0].id&&!pendingTune')
        print('PASS failed switch stays stopped; late response cannot replace a newer tune')
        playlist = f'#EXTM3U\n#EXTINF:-1,Slow\n{server.base}/slow.m3u8\n#EXTINF:-1,Fast\n{server.base}/fast.m3u8'
        assert cmd('import_text', text=playlist) == 2
        server.disconnected=threading.Event()
        js('sourceAdded(2)')
        server.pending.clear();server.release.clear()
        try:
            js('play(channels.find(c=>c.name==="Slow"))')
            assert server.pending.wait(3), 'slow HLS was not opened'
            start=time.monotonic()
            js('play(channels.find(c=>c.name==="Fast"))')
            wait(lambda:status()['phase']=='playing' and status()['width']==320, 3)
            elapsed=time.monotonic()-start
            assert elapsed < 2, elapsed
            assert server.disconnected.wait(1), 'the old HLS request remained connected'
            delay=server.disconnected_at-start
            assert 0 <= delay < 1, delay
            print('PASS stalled HLS socket disconnected in %.3fs'%delay)
            print('PASS new HLS plays in %.3fs while old playlist request is stalled'%elapsed)
        finally:
            server.release.set()

if __name__=='__main__':run()
