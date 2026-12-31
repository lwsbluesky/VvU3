"""Reproducible local SAPI speech test. Only synthetic phrases and the fixture Tiny model."""
import argparse, json, os, re, subprocess, tempfile, time, wave
from pathlib import Path
import win32com.client
ROOT = Path(__file__).resolve().parents[1]
PHRASES = {
    'en': ('Zira', 'Good morning everyone. The weather is sunny today. The next train will arrive at the station in ten minutes. Thank you for your help.'),
    'zh': ('Huihui', '大家早上好。今天天气很好。下一班火车将在十分钟后到达车站。非常感谢大家的帮助。'),
}

def synthesize(folder, language):
    name, phrase = PHRASES[language]
    voice = win32com.client.Dispatch('SAPI.SpVoice')
    voice.Voice = next(v for v in voice.GetVoices() if name in v.GetDescription())
    stream = win32com.client.Dispatch('SAPI.SpFileStream')
    stream.Format.Type = 18  # 16 kHz, 16 bit, mono
    path = folder / (language+'.wav')
    stream.Open(str(path), 3, False)
    voice.AudioOutputStream = stream
    voice.Speak(phrase)
    stream.Close()
    return path

def test(engine, folder, language, hop, auto):
    path = synthesize(folder, language)
    env = {k:v for k,v in os.environ.items() if not k.startswith('VVU3_')}
    env.update(VVU3_ASR_MODE='offline',VVU3_OFFLINE_MODEL='tiny',VVU3_ASR_LANGUAGE='' if auto else language,
               VVU3_MODELS_DIR=str(ROOT/'reports/fixtures'),VVU3_WHISPER_CLI=str(ROOT/'runtime/whisper/whisper-cli.exe'))
    with subprocess.Popen([engine],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,
                          text=True,encoding='utf8',env=env) as worker, wave.open(str(path)) as src:
        size=round(hop*src.getframerate()); i=0; results=[]; times=[]
        while data:=src.readframes(size):
            i+=1
            clip=folder/f'{i}.wav'
            with wave.open(str(clip),'wb') as out:
                out.setparams(src.getparams());out.writeframes(data.ljust(size*src.getsampwidth()*src.getnchannels(),b'\0'))
            start=time.perf_counter()
            job=dict(id=i,session=dict(generation=1,epoch=0),operation='stream',text='',audio_path=str(clip))
            worker.stdin.write(json.dumps(job)+'\n');worker.stdin.flush()
            reply=json.loads(worker.stdout.readline()); assert reply['ok'],reply['error']
            times.append(round(time.perf_counter()-start,3));results.append(json.loads(reply['text'])['original'])
        worker.stdin.close()
    norm=lambda s:re.sub(r'[^a-z0-9\u3400-\u9fff]','',s.lower())
    ref=norm(PHRASES[language][1]);heard=norm(' '.join(results));dist=list(range(len(heard)+1))
    for i,a in enumerate(ref,1):
        prev,dist=dist,[i]
        for j,b in enumerate(heard,1):dist.append(min(prev[j]+1,dist[-1]+1,prev[j-1]+(a!=b)))
    print(language, 'auto' if auto else 'fixed', 'edits',dist[-1],'of',len(ref),'first_s',round(hop+times[0],3),'compute_s',times,results,flush=True)
    assert heard

if __name__=='__main__':
    parser=argparse.ArgumentParser();parser.add_argument('--engine',default=ROOT/'target/release/vvu3-ai-engine.exe',type=Path)
    parser.add_argument('--hop',default=2.0,type=float);args=parser.parse_args()
    with tempfile.TemporaryDirectory(dir=ROOT/'.tools/temp') as folder:
        for auto in (False,True):
            for language in PHRASES:test(args.engine,Path(folder),language,args.hop,auto)
