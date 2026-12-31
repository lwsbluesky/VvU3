"""Hold a synthetic Portal lookup open to observe the old decoder during a switch."""
import json
import time
import threading
from urllib.parse import parse_qs, urlsplit
from regression_desktop import Fixture, app, invoke, portable, station, wait

class DelayedPortal(Fixture):
    def do_GET(self):
        url=urlsplit(self.path)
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

if __name__=='__main__':run()
