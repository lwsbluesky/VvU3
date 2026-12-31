'use strict';
const sourceDialog=dialog('source-dialog','添加配置',[
 '<div class="segmented"><button type="button" id="source-basic-tab" class="active">基本</button><button type="button" id="source-advanced-tab">高级</button></div><form id="source-form"><section id="source-basic">',
 selectField('source-kind','来源',[['url','订阅地址'],['stream','单条直播地址'],['file','本地文件'],['clipboard','粘贴频道列表'],['xtream','Xtream Codes'],['stalker','Stalker Portal'],['blank','空白配置']]),
 '<div id="source-address-row">'+field('profile-url','订阅 / 服务器 / 本地文件地址')+'<button type="button" id="profile-file" class="outline">选择本地文件…</button></div>',
 field('profile-name','名称（留空使用地址中的名称）'),'<div id="source-credentials">'+field('profile-user','用户名')+field('profile-password','密码（编辑时留空保留）','password')+'</div>',field('profile-mac','设备 MAC 地址'),
 '<div id="source-text-row"><label>频道内容<textarea id="profile-text" rows="6" placeholder="粘贴订阅链接、直播地址、M3U 或 名称,地址"></textarea></label></div>',
 '<h3>更新与选项</h3>',selectField('profile-update_hours','更新频率',[[0,'不自动更新'],[1,'每小时'],[6,'每 6 小时'],[12,'每 12 小时'],[24,'每天'],[168,'每周']]),
 selectField('profile-neighbor_mode','直播预缓存',[['off','关闭（仅播放当前台）'],['direction','沿切台方向预缓存 1 台'],['both','上一台、下一台各预缓存 1 台']]),
 '<p class="muted">预缓存会持续使用流量，双向模式最多同时播放 3 路。请确认订阅允许多路播放；仅限单连接时保持关闭。</p>',
 checkField('profile-update_on_open','打开时强制更新'),checkField('profile-logos','显示频道台标',true),checkField('profile-subtitles','此直播源允许开启字幕翻译',true),
 '<p class="muted">保存后切换到此订阅源。配置未更改时使用本地频道列表；如需重新获取，请点“刷新”。</p></section><section id="source-advanced" hidden><h3>节目单与请求头</h3>',
 field('profile-epg_url','节目单地址（留空仅自动加载列表自带节目单）'),field('profile-ua','User-Agent（留空使用默认）'),field('profile-referer','Referer（留空不发送）'),
 '<label>其他请求头<textarea id="profile-extra" rows="4" placeholder="每行一条，如 Origin: https://example.com"></textarea></label><p class="muted">列表中频道自带的请求头优先。请使用已有授权的账号或设备。</p><div class="settings-grid">',
 field('profile-epg_shift','节目单时差（分钟）','number','0'),field('profile-replay_shift','回看时差（分钟）','number','0'),'</div><h3>回看规则</h3><label>规则模板<textarea id="profile-catchup" rows="3" placeholder="留空使用线路自带规则；支持 {utc}、{utcend}、{duration}、{Y}、{m} 等"></textarea></label>',
  field('profile-catchup_days','回看天数','number','7'),'<p class="muted">未声明模板的 PLTV / TVOD 线路会自动使用 playseek 回看。默认 7 天，填 0 可关闭自动识别。线路自带规则优先。</p></section><p id="source-error" class="feedback" role="status"></p><div class="dialog-footer"><button type="button" id="source-delete" class="primary" hidden>删除配置</button><button type="submit" id="source-save" class="primary">添加并切换</button></div></form>'
].join(''),true);
let sourceId='',sourceData=null,sourceSaving=false,sourceOriginal=null,sourceRequest=0;
const profileKeys=['url','name','user','password','mac','text','update_hours','update_on_open','logos','subtitles','neighbor_mode','epg_url','ua','referer','extra','epg_shift','replay_shift','catchup','catchup_days'];
function sourceKindChanged(){const kind=$('source-kind').value;$('source-address-row').hidden=['blank','clipboard'].includes(kind);$('profile-file').hidden=kind!=='file';$('source-credentials').hidden=kind!=='xtream';$('profile-mac').parentElement.hidden=kind!=='stalker';$('source-text-row').hidden=!['blank','clipboard'].includes(kind);}
async function fillSourceInput(text){
  const input=await call('classify_source_input',{text});
  $('source-kind').value=input.kind;
  const field=input.kind==='clipboard'?'profile-text':'profile-url';
  $(field).value=input.value;
  sourceKindChanged();
  $(field).focus();
}
$('profile-text').addEventListener('paste',e=>{
  if($('source-kind').value!=='clipboard'||$('profile-text').value.trim())return;
  const text=e.clipboardData?.getData('text/plain');
  if(!text)return;
  e.preventDefault();
  attempt(()=>fillSourceInput(text));
});
function sourceTab(advanced){$('source-basic').hidden=advanced;$('source-advanced').hidden=!advanced;$('source-basic-tab').classList.toggle('active',!advanced);$('source-advanced-tab').classList.toggle('active',advanced);}
$('source-basic-tab').onclick=()=>sourceTab(false);$('source-advanced-tab').onclick=()=>sourceTab(true);$('source-kind').onchange=sourceKindChanged;
const manager=dialog('source-manager','订阅源管理',`
  <div class="manager-toolbar">
    <input id="source-search" type="search" placeholder="搜索名称或类型" aria-label="搜索订阅源" autocomplete="off">
    <button class="primary" id="source-add">＋ 添加订阅源</button>
  </div>
  <div class="manager-summary"><span id="source-total"></span><span id="manager-status" role="status"></span></div>
  <div id="source-list" role="list" aria-label="订阅源列表"></div>`,true);
const deleteDialog=dialog('source-confirm','删除订阅源',`
  <p id="delete-description"></p>
  <div class="dialog-footer"><button id="delete-cancel" class="outline" autofocus>取消</button><button id="delete-confirm" class="primary">确认删除</button></div>`);
const kinds=new Map([...$('source-kind').options].map(o=>[o.value,o.textContent]));
function sourceLabel(p){return kinds.get(p.kind)||'其他来源';}
function renderSources(){
  const {profiles,selected}=sourceData;
  const query=$('source-search').value.trim().toLocaleLowerCase();
  const list=profiles.filter(p=>`${p.name} ${sourceLabel(p)}`.toLocaleLowerCase().includes(query));
  $('source-total').textContent=(query?`找到 ${list.length} 个 · `:'')+`共 ${profiles.length} 个订阅源`;
  const frag=document.createDocumentFragment();
  for(const p of list){
    const active=p.id===selected;
    const row=document.createElement('article');row.className='source-item';row.dataset.sourceId=p.id;
    row.setAttribute('role','listitem');
    if(active)row.setAttribute('aria-current','true');
    const copy=document.createElement('div');copy.className='source-description';
    const title=document.createElement('div');title.className='source-title';
    const name=document.createElement('strong');name.textContent=p.name;name.title=p.name;title.append(name);
    if(active){const tag=document.createElement('span');tag.textContent='当前使用';title.append(tag);}
    const detail=document.createElement('small');
    detail.textContent=`${sourceLabel(p)} · ${p.count.toLocaleString()} 个频道`;
    const schedule=[p.updateOnOpen?'打开时更新':'',p.updateHours?`每 ${p.updateHours} 小时`:''].filter(Boolean).join(' / ');
    const updated=document.createElement('small');
    updated.textContent=(p.updated?'上次更新 '+new Date(p.updated*1000).toLocaleString('zh-CN',{hour12:false}):'尚未更新')+' · '+(schedule||'手动更新');
    copy.append(title,detail,updated);
    const actions=document.createElement('div');actions.className='source-actions';
    function button(label,action,style='outline'){
      const b=document.createElement('button');b.className=style;b.textContent=label;
      b.setAttribute('aria-label',`${label} ${p.name}`);b.onclick=action;actions.append(b);
    }
    if(active)button('刷新',()=>refreshSource(p.id));
    else button('切换',()=>switchSource(p.id),'primary');
    button('修改',()=>editSource(p.id));
    button('删除',()=>confirmDelete(p.id),'outline danger');
    row.append(copy,actions);frag.append(row);
  }
  if(!list.length){const empty=document.createElement('p');empty.className='source-empty';empty.textContent=query?'没有匹配的订阅源。':'还没有订阅源。点击“添加订阅源”开始导入频道。';frag.append(empty);}
  $('source-list').replaceChildren(frag);
}
async function loadSources(){
  const serial=++sourceRequest,data=await call('list_sources');
  if(serial!==sourceRequest)return;
  sourceData=data;
  const select=$('source-select'),options=document.createDocumentFragment();
  if(!data.selected)options.append(new Option(data.profiles.length?'请选择订阅源':'我的频道库',''));
  for(const p of data.profiles)options.append(new Option(`${p.name} · ${p.count}`,p.id));
  select.replaceChildren(options);select.value=data.selected;
  if(manager.open)renderSources();
}
async function openManager(){
  if(sourceSaving)return;
  $('source-search').value='';$('manager-status').textContent='';
  showDialog('source-manager');$('source-search').focus();
  if(sourceData)renderSources();
  try{await loadSources();}catch(e){$('manager-status').textContent=errorText(e);}
}
$('source-manage').onclick=$('settings-sources').onclick=openManager;
$('source-search').oninput=()=>{if(sourceData)renderSources();};
$('source-add').onclick=()=>editSource('');
function readProfile(){
  const profile={id:sourceId,kind:$('source-kind').value};
  for(const key of profileKeys){
    const x=$('profile-'+key);
    profile[key]=x.type==='checkbox'?x.checked:['update_hours','epg_shift','replay_shift','catchup_days'].includes(key)?Number(x.value||0):x.value.trim();
  }
  return profile;
}
async function openSource(kind='url',id=''){
  const p=id?await call('get_source',{id}):{kind,logos:true,subtitles:true,neighbor_mode:'off',update_hours:0,epg_shift:0,replay_shift:0,catchup_days:7};
  sourceId=id;
  for(const key of profileKeys){const e=$('profile-'+key);if(e.type==='checkbox')e.checked=!!p[key];else e.value=p[key]??'';}
  $('source-kind').value=p.kind||kind;sourceKindChanged();sourceTab(false);
  sourceOriginal=id?readProfile():null;
  sourceDialog.querySelector('h2').textContent=id?'修改订阅源':'添加订阅源';
  $('source-delete').hidden=!id;$('source-save').textContent=id?'保存并切换':'添加并切换';
  $('source-error').textContent='';showDialog('source-dialog');sourceDialog.scrollTop=0;
  if(!id&&kind==='clipboard'){
    try{
      const text=await call('read_clipboard');
      if(sourceDialog.open&&$('source-kind').value==='clipboard'&&!$('profile-text').value)await fillSourceInput(text);
    }catch(e){$('source-error').textContent=errorText(e)+'，也可以直接粘贴。';}
  }
  if(!id&&kind==='file'){const file=await call('choose_source_file');if(file)$('profile-url').value=file;}
}
function editSource(id){
  if(sourceSaving)return;
  return openSource('url',id).catch(e=>sourceFeedback(errorText(e)));
}
function sourceFeedback(text){
  if(sourceDialog.open)$('source-error').textContent=text;
  else if(manager.open)$('manager-status').textContent=text;
  else message(text);
}
sourceDialog.addEventListener('close',()=>{
  if(sourceDialog.open)return;
  sourceOriginal=null;$('profile-password').value='';$('profile-text').value='';
});
function closeEditor(){if(sourceDialog.open)closeDialog('source-dialog');}
function closeSourceDialogs(){
  closeEditor();if(manager.open)closeDialog('source-manager');
}
async function sourceAdded(count,notice=`已切换直播源 · ${count} 个频道`){
  resetSourceView(true);closeSourceDialogs();
  await Promise.all([loadSources(),loadCatalog(),refreshMulti()]);
  await poll(true);message(notice);refreshViewport();
}
async function sourceJob(label,task){
  if(sourceSaving)return;
  sourceSaving=true;
  const controls=[...document.querySelectorAll('.source-picker button,#source-select,#import-open,#empty-import,#clear-channels,#source-dialog button,#source-manager button')];
  controls.forEach(b=>b.disabled=true);sourceFeedback(label);
  try{await task();}
  catch(e){$('source-select').value=sourceData?.selected||'';sourceFeedback(errorText(e));}
  finally{sourceSaving=false;controls.forEach(b=>b.disabled=false);}
}
for(const d of [manager,sourceDialog])d.addEventListener('cancel',e=>{if(sourceSaving)e.preventDefault();});
$('source-form').onsubmit=e=>{
  e.preventDefault();if(sourceSaving)return;
  const profile=readProfile(),active=sourceId&&sourceId===sourceData?.selected;
  const changes=sourceOriginal?Object.keys(profile).filter(key=>profile[key]!==sourceOriginal[key]):null;
  if(changes?.length===0){
    // No source IPC, fetch, catalog write, guide reset or stop for the active source.
    if(active){closeEditor();sourceFeedback('配置未更改');return;}
    return switchSource(sourceId);
  }
  return sourceJob('正在保存订阅源…',async()=>{
    const count=await call('save_source',{profile});
    if(active&&profile.name&&changes.every(key=>['name','update_hours','update_on_open','neighbor_mode'].includes(key))){
      closeEditor();await loadSources();if(changes.includes('neighbor_mode'))await poll(true);sourceFeedback('订阅源已保存');
    }else await sourceAdded(count);
  });
};
function switchSource(id){
  if(!id||id===sourceData?.selected)return;
  return sourceJob('正在切换订阅源…',async()=>sourceAdded(await call('select_source',{id})));
}
function refreshSource(id){
  if(!id)return sourceFeedback('请先选择订阅源');
  return sourceJob('正在重新读取订阅源…',async()=>{
    const count=await call('refresh_source',{id});
    await sourceAdded(count,`订阅源已刷新 · ${count} 个频道`);
  });
}
function confirmDelete(id){
  if(sourceSaving)return;
  const p=sourceData?.profiles.find(p=>p.id===id);
  if(!p)return sourceFeedback('订阅源不存在，请重新打开管理界面');
  const active=id===sourceData.selected;
  $('delete-description').textContent=`将删除“${p.name}”及其中的 ${p.count} 个频道和收藏。${active?'当前播放也会停止。':''}此操作无法撤销。`;
  $('delete-confirm').onclick=()=>{
    closeDialog('source-confirm');
    return sourceJob('正在删除订阅源…',async()=>{
      await call('delete_source',{id});closeEditor();
      if(active){resetSourceView();await Promise.all([loadCatalog(),refreshMulti()]);await poll(true);}
      await loadSources();sourceFeedback('订阅源已删除');
    });
  };
  showDialog('source-confirm');
}
$('delete-cancel').onclick=()=>closeDialog('source-confirm');
$('profile-file').onclick=()=>attempt(async()=>{const path=await call('choose_source_file');if(path)$('profile-url').value=path;});
$('source-delete').onclick=()=>confirmDelete(sourceId);
$('source-select').onchange=()=>switchSource($('source-select').value);
$('source-edit').onclick=()=>editSource($('source-select').value);
$('source-refresh').onclick=()=>refreshSource($('source-select').value);
