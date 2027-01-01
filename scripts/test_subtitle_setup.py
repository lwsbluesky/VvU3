"""Release WebView + synthetic HLS. Never contacts a public AI service or loads user data."""
import hashlib
import re
import shutil
from regression_desktop import app, portable, station, wait, invoke, FIX, PROOF, ROOT


def run():
    print('release', PROOF, flush=True)
    with portable() as folder, station(folder, speech=True) as server, app(folder) as page:
        js = page.evaluate

        def command(name, **kw):
            return invoke(page, name, **kw)

        def select(field, value):
            js("([field,v])=>{const el=$('setting-'+field);el.value=v;el.dispatchEvent(new Event('change'));}", [field, value])

        def save():
            js("$('settings-status').textContent='';$('settings-save').click()")
            wait(lambda: js("!$('settings-save').disabled && $('settings-status').textContent.length>0"))
            assert js("!$('settings-dialog').open && $('settings-status').textContent.startsWith('设置已保存')")

        wait(lambda:js("!document.body.classList.contains('booting')"))
        command('save_source', profile=dict(kind='url', name='QA', url=server.base+'/list.m3u', subtitles=True))
        js('Promise.all([loadCatalog(),loadSources()])')
        js("openSettings()")
        select('ai_provider', 'deepseek')
        assert js("$('setting-ai_model').value==='deepseek-flash'")
        js("$('setting-ai_key').value='fixture-only'")
        save()
        assert js("$('settings-status').textContent.includes('原生字幕可直接使用')")
        js("play(channels[0])")
        wait(lambda:js("lastStatus?.playback.phase==='playing' && lastStatus.playback.position>0.3"), 14)
        js("$('captions-toggle').click()")
        wait(lambda:js("$('settings-dialog').open && document.activeElement===$('setting-asr_mode')"))
        assert js("$('asr-hint').textContent.includes('本机流式识别') && !subtitleWanted")
        assert not command('status')['aiEnabled']
        print('PASS missing ASR opens speech setup without starting a worker', flush=True)

        assert js("!$('setting-asr_mode').querySelector('[value=deepseek]') && $('asr-hint').textContent.includes('只负责文字翻译')")
        s=command('get_settings')
        assert s['asr_mode']=='offline' and s['ai_key_set'] and not s['ai_key'] and not s['asr_key_set']
        print('PASS DeepSeek text only, credentials remain masked', flush=True)

        js("$('news-preset').click()")
        preset=js("collectSettings()")
        assert preset['offline_model']=='sensevoice' and preset['language_models']=={'zh':'sensevoice','en':'tiny'}
        assert any(m['id']=='sensevoice' and m['bytes']==239549735 and not m['ready'] for m in command('model_status'))
        assert not command('get_settings')['language_models']
        print('PASS news preset, bilingual overrides, no implicit download or save',flush=True)
        # No live DeepSeek calls. Prepare a known Whisper model and a loopback translator.
        md=folder/'data/models';md.mkdir(exist_ok=True)
        model=md/'ggml-tiny.bin';shutil.copyfile(FIX/'ggml-tiny.bin',model)
        (md/'tiny.ready').write_text(hashlib.sha256(model.read_bytes()).hexdigest())
        assert any(m['id']=='tiny' and m['ready'] for m in command('model_status'))
        # Use only an isolated installation. A sparse file is sufficient for the
        # UI status probe; real recognition and the integrity checks run separately.
        for name,size in [('model.int8.onnx',239233841),('sensevoice.tokens',315894)]:
            with (md/name).open('wb') as f:
                f.truncate(size)
        source=(ROOT/'crates/core/src/lib.rs').read_text(encoding='utf8')
        sha=re.search(r'SENSE_MODEL_SHA: &str =\s*"([a-f0-9]{64})"',source)[1]
        (md/'sensevoice.ready').write_text(sha)
        js('refreshModels()')
        delete="document.querySelector('[data-model=sensevoice] .model-delete').click()"
        js(delete)
        assert js("$('model-remove-dialog').open && $('model-remove-detail').textContent.includes('240 MB')")
        js("$('model-keep').click()")
        assert (md/'model.int8.onnx').exists()
        js(delete);js("$('model-delete').click()")
        wait(lambda:js("document.querySelector('[data-model=sensevoice] button')?.textContent==='下载'"))
        assert all(not (md/name).exists() for name in ('sensevoice.ready','model.int8.onnx','sensevoice.tokens'))
        assert js('collectSettings()').get('language_models')==preset['language_models']
        assert model.exists() and (md/'tiny.ready').exists()
        print('PASS model size, cancel, confirmed deletion, sibling files, selections and re-download UI',flush=True)
        select('asr_mode','offline'); select('offline_model','tiny'); select('ai_provider','custom')
        assert js("!$('offline-options').hidden && $('whisper-connection').hidden")
        js("base=>{$('setting-ai_endpoint').value=base+'/translate';$('setting-ai_model').value='fixture';$('setting-asr_language').value='en';}",server.base)
        save()
        assert not command('get_settings')['ai_key_set']
        assert command('get_settings')['language_models']=={'zh':'sensevoice','en':'tiny'}
        js("openSettings(true)")
        js("$('translation-test').click()")
        wait(lambda:js("$('translation-test').nextElementSibling.textContent.includes('未测试语音识别')"))
        js("$('asr-test').click()")
        wait(lambda:js("$('asr-test').nextElementSibling.textContent.toLowerCase().includes('hello')"),22)
        print('PASS local Whisper and translation probes are independent',flush=True)
        js("closeDialog('settings-dialog');play(channels[0])")
        wait(lambda:js("lastStatus.playback.phase==='playing' && lastStatus.playback.position>.25"))
        assert not command('get_settings')['record_captions']
        # Check the snapshot that populated the visible summary. A separate
        # caption_status call can already be on the next, untranslated cue.
        v=wait(lambda:js("""lastStatus?.session.generation===session.generation &&
            $('caption-summary').textContent==='本地译文' && lastStatus.captions"""),22)
        assert v['enabled'] and v['source']=='offline' and v['original'] and v['translation']=='本地译文'
        assert v['sequence']>=1 and not command('get_journal')
        assert js("call('delete_model',{id:'tiny'}).then(()=>false,e=>errorText(e).includes('正在使用'))")
        assert model.exists() and command('caption_status')['enabled']
        print('PASS active model deletion refused even through direct invocation',flush=True)
        assert '/asr' not in server.calls and server.calls.count('/translate')>=2
        js("$('captions-toggle').click()")
        wait(lambda:not command('caption_status')['enabled'])
        wait(lambda:not js('captionStarting'))
        js('poll(true)');js('poll(true)')
        assert not command('caption_status')['enabled']
        js('play(channels[1])');wait(lambda:command('caption_status')['enabled'])
        wait(lambda:command('caption_status')['translation']=='本地译文',20)
        before=command('caption_status')['sequence']
        revision=command('status')['captionRevision']
        cfg=command('get_settings');cfg.update(record_captions=True,subtitle_size=37,subtitle_align='left')
        command('save_settings',settings=cfg)
        assert command('caption_status')['sequence']>=before and command('status')['captionRevision']==revision
        wait(lambda:command('get_journal'),15)
        cfg.update(translate_subtitles=False,record_captions=False);command('save_settings',settings=cfg)
        wait(lambda:not command('caption_status')['enabled'] and not js('captionStarting'))
        js('play(channels[0])');wait(lambda:js("lastStatus.playback.phase==='playing' && lastStatus.playback.position>.8"))
        assert not command('caption_status')['enabled']
        cfg.update(translate_subtitles=True,subtitle_order='translation_only')
        command('save_settings',settings=cfg)
        wait(lambda:command('caption_status')['enabled'])
        def translated_only():
            view=command('caption_status')
            assert not view['original'] and not view['preview']
            return view['source']=='offline' and view['translation']=='本地译文'
        wait(translated_only,20)
        print('PASS offline translation-only after enabling translation during playback',flush=True)
        print('PASS automatic captions, manual opt-out, next channel, journal-only toggle and settings on/off',flush=True)
    print('PASS playback lifecycle',flush=True)

if __name__=='__main__':
    run()
