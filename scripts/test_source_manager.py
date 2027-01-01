"""Windows/WebView release checks; synthetic streams and disposable user data only."""
from pathlib import Path
import os
import base64
import time
from regression_desktop import ROOT, PROOF, app, portable, station, wait, invoke
from test_mouse_playback import windows, u

OUT = Path(os.environ.get('VVU3_QA_OUT',ROOT/'reports/source-manager-20261230'))
OUT.mkdir(exist_ok=True)


def exercise(folder, srv, page):
    js = page.evaluate
    cmd = lambda name, **args: invoke(page, name, **args)
    click = lambda id: js("id=>$(id).click()", id)
    check = lambda expression: wait(lambda: js(expression))
    def shot(name):
        (OUT / f'{name}.png').write_bytes(base64.b64decode(page.send('Page.captureScreenshot',format='png')['data']))
    def panel():
        click('source-manage')
        check("$('source-manager').open && !sourceSaving")
    def button(index, label):
        js("([i,label])=>[...$('source-list').children[i].querySelectorAll('button')].find(b=>b.textContent===label).click()",[index,label])
    def edited():
        check("$('source-dialog').open && !$('source-save').disabled")
    def saved():
        check("!sourceSaving && !$('source-dialog').open")
    def activate_url(name):
        click('source-add');edited()
        js("([name,url])=>{$('profile-name').value=name;$('profile-url').value=url}",[name,srv.base+'/list.m3u'])
        click('source-save');saved();check('channels.length===5')
    def layout():
        return js("[...document.querySelectorAll('.sidebar,#guide-panel')].map(e=>e.getBoundingClientRect().width>1)")
    check("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length")
    main=wait(lambda: windows(page.pid,'Tauri Window'))[0]
    assert layout()==[True,True]
    assert u.PostMessageW(main,0x112,0xf030,0)  # WM_SYSCOMMAND / SC_MAXIMIZE
    wait(lambda:cmd('window_mode')['maximized'])
    js('changeWindow()');assert not js('cinema') and layout()==[True,True]
    click('fullscreen');check('cinema');assert layout()==[False,False]
    click('exit-cinema');check('!cinema');assert layout()==[True,True]
    assert u.PostMessageW(main,0x112,0xf120,0)  # SC_RESTORE
    wait(lambda:not cmd('window_mode')['maximized'])
    click('picture-only');check('borderless');assert layout()==[True,True]
    click('picture-only');check('!borderless');assert layout()==[True,True]
    print('PASS native maximize, full screen, exit, borderless and restore',flush=True)
    click('ai-open');click('ai-settings');check("$('settings-dialog').open && modelEntries.length")
    assert js("""(()=>{
        const content=$('settings-content'), dialog=$('settings-dialog');
        const close=dialog.querySelector('[data-close]'), save=$('settings-save');
        const pinned=()=>[close,save].map(el=>el.getBoundingClientRect().y);
        const before=pinned();
        content.scrollTop=content.scrollHeight;
        return dialog.offsetWidth>=Math.min(800,innerWidth*.9) && content.scrollTop>0 &&
            pinned().every((y,i)=>before[i]===y) && [close,save].every(el=>{
              const r=el.getBoundingClientRect();
              return el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
            });
    })()""")
    js("document.querySelector('[aria-controls=settings-style]').click()")
    assert js("$('settings-content').scrollTop===0 && $('setting-subtitle_size').offsetWidth>0")
    js("$('setting-subtitle_size').value=100;$('settings-save').click()")
    check("!$('settings-save').disabled && $('settings-status').textContent.includes('范围')")
    assert js("$('settings-dialog').open")
    js("$('setting-subtitle_size').value=33;$('settings-save').click()")
    check("!$('settings-dialog').open");assert cmd('get_settings')['subtitle_size']==33
    click('settings-open');check("$('settings-dialog').open");click('settings-sources');check("$('source-manager').open")
    assert js("$('source-list').querySelector('.source-empty')!==null")
    js("closeDialog('source-manager');closeDialog('settings-dialog')")
    print('PASS subtitle validation keeps editor open, save closes, settings opens source manager',flush=True)
    panel();activate_url('家庭频道')
    first=cmd('list_sources')['selected']
    check("channels[0]?.now==='当前新闻'")
    a=js('channels[0].id');guide=cmd('get_guide',id=a,dayStart=srv.clock-3600,dayEnd=srv.clock)
    assert len(guide['programmes'])==1 and guide['programmes'][0]['live']
    assert not cmd('get_source',id=first)['text']
    js('play(channels[0])');check("lastStatus?.playback?.phase==='playing' && lastStatus.playback.width>0")
    shot('playback-layout')
    key=cmd('status')['session'];before=srv.calls.count('playlist')
    files=[folder/'data'/name for name in ('catalog.json','sources.json','selection.json')]
    mtimes=[x.stat().st_mtime_ns for x in files]
    click('source-edit');edited()
    assert js("""(()=>{const shape=b=>{const c=getComputedStyle(b);return [c.width,c.height,c.background,c.color,c.borderRadius,c.fontWeight].join()};return shape($('source-delete'))===shape($('source-save'))})()""")
    shot('editor');click('source-save');saved()
    assert cmd('status')['session']==key and js('activePlayback')
    assert cmd('save_source',profile=cmd('get_source',id=first))==5
    assert [x.stat().st_mtime_ns for x in files]==mtimes
    click('source-edit');edited();js("$('profile-name').value='家庭电视';$('profile-update_hours').value='6'");click('source-save');saved()
    assert cmd('status')['session']==key and cmd('list_sources')['profiles'][0]['name']=='家庭电视'
    assert srv.calls.count('playlist')==before and js('activePlayback')
    print('PASS identical buttons, unchanged save with no writes/requests, rename and scheduling preserve playback',flush=True)
    panel();click('source-add');edited()
    js("base=>{$('source-kind').value='clipboard';sourceKindChanged();$('profile-name').value='本地精选';$('profile-text').value='测试,'+base+'/live.m3u8'}",srv.base)
    click('source-save');saved();check('channels.length===1')
    panel();check("$('source-list').children.length===2");shot('manager')
    assert js("document.querySelectorAll('.source-item[aria-current]').length===1 && !$('source-list').textContent.includes('127.0.0.1')")
    js("$('source-search').value='家庭';$('source-search').dispatchEvent(new Event('input'))")
    assert js("$('source-list').children.length===1")
    button(0,'修改');edited();click('source-save');saved();check('channels.length===5')
    assert cmd('list_sources')['selected']==first and srv.calls.count('playlist')==before
    panel();button(1,'切换');saved();check('channels.length===1')
    panel();button(0,'切换');saved();check('channels.length===5')
    assert srv.calls.count('playlist')==before
    click('source-refresh');check('!sourceSaving');assert srv.calls.count('playlist')==before+1
    js('play(channels[0])');check("lastStatus?.playback?.phase==='playing'")
    key=cmd('status')['session']
    panel();button(1,'删除');check("$('source-confirm').open");click('delete-cancel')
    assert len(cmd('list_sources')['profiles'])==2
    button(1,'删除');click('delete-confirm');check("!sourceSaving && $('source-list').children.length===1")
    assert cmd('status')['session']==key and js('activePlayback')
    print('PASS search, add, switch, cached edit, explicit refresh, cancel delete and delete inactive',flush=True)
    button(0,'修改');edited()
    js("base=>{$('profile-url').value=base+'/missing'}",srv.base);click('source-save')
    check("!sourceSaving && $('source-error').textContent.length>0");assert js("$('source-dialog').open")
    assert cmd('status')['session']==key and cmd('list_sources')['selected']==first
    js("closeDialog('source-dialog');closeDialog('source-manager')")
    js('play(channels[1])');selected=js('channels[1].id');assert cmd('get_catalog')['current']==selected
    print('PASS failed update preserves current source and player',flush=True)
    return selected


def run():
    print('binary',PROOF,flush=True)
    with portable() as folder,station(folder) as server:
        with app(folder) as page:
            selected=exercise(folder,server,page)
        with app(folder) as page:
            js=page.evaluate
            wait(lambda:js('sourceData && channels.length===5'))
            assert js('current')==selected and js('sourceData.profiles[0].name')=='家庭电视'
            js("$('source-edit').click()")
            wait(lambda:js("$('source-dialog').open"))
            js("$('source-delete').click();$('delete-confirm').click()")
            wait(lambda:js('!sourceSaving && !channels.length && !sourceData.profiles.length'))
            print('PASS encrypted selection and rename persist after restart, active delete clears view',flush=True)

if __name__=='__main__':
    run()
