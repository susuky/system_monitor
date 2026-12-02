'use strict';
// Publish a historical snapshot and its process rows together. A later selection
// owns the screen even if an earlier network request finishes last.
class SnapshotSelection {
  constructor({onPending, onCommit}) { this.generation=0;this.onPending=onPending;this.onCommit=onCommit; }
  async load(request, fetchers) {
    const generation=++this.generation;
    this.onPending(true,request);
    try {
      const [snapshot,processes]=await Promise.all([fetchers.snapshot(),fetchers.processes()]);
      if(generation!==this.generation)return false;
      if(request.exact&&(!Number.isFinite(snapshot.snapshot?.timestamp)||Math.abs(snapshot.snapshot.timestamp-request.at)>.001)){const error=new Error('No recorded snapshot at this event time');error.code='NO_EVENT_SAMPLE';throw error;}
      this.onCommit({snapshot,processes},request);
      this.onPending(false,request);
      return true;
    } catch(error) {
      if(generation!==this.generation)return false;
      this.onPending(false,request);
      throw error;
    }
  }
  cancel() {this.generation++;this.onPending(false,null);}
}
function eventInspection(event) {
  const metric=event.rule==='gpu_temperature'?'temperature':event.rule==='gpu_idle'?'gpu':event.rule==='host_offline'?'cpu':event.rule;
  return {host:event.host_id,at:event.context?.timestamp??event.started_at,metric:metric||'cpu',...(event.rule?.startsWith('gpu')&&Number.isInteger(event.context?.index)?{gpuIndex:event.context.index}:{})};
}
function readLocation(search) {
  const p=new URLSearchParams(search),number=key=>p.has(key)&&p.get(key)!==''&&Number.isFinite(Number(p.get(key)))?Number(p.get(key)):null;
  const views=['monitor','events','settings'],metrics=['cpu','memory','gpu','gpu_memory','disk','temperature'];
  const at=number('at'),until=number('until'),seconds=number('seconds'),gpuIndex=number('gpu_index');
  return {host:p.get('host')||'local',view:views.includes(p.get('view'))?p.get('view'):'monitor',
    metric:metrics.includes(p.get('metric'))?p.get('metric'):'cpu',
    seconds:seconds!==null&&seconds>=60&&seconds<=31536000?seconds:3600,
    at:at!==null&&at>0?at:null,until:until!==null&&until>0?until:null,
    gpuIndex:Number.isInteger(gpuIndex)&&gpuIndex>=0?gpuIndex:null};
}
function selectionTarget(state) {
  const pending=state.pendingSelection;
  return {at:pending?.live?null:pending?.at??state.at,exact:pending?.exact??true};
}
function historyIndex(rows, at, metric) {
  if(!rows.length)return -1;
  const stamp=row=>row[metric+'_max_at']??row.timestamp;
  return rows.reduce((best,row,index)=>Math.abs(stamp(row)-at)<Math.abs(stamp(rows[best])-at)?index:best,0);
}
function metricProcessSort(metric) {
  return metric==='memory'?'memory':['gpu','gpu_memory','temperature'].includes(metric)?'gpu_memory':'cpu';
}
function processResource(sort,metric) {
  if(['cpu','memory','gpu_memory'].includes(sort))return sort;
  return metric==='memory'?'memory':['gpu','gpu_memory','temperature'].includes(metric)?'gpu_memory':'cpu';
}
function gpuSummary(gpus=[],focusedIndex=null) {
  const known=n=>typeof n==='number'&&Number.isFinite(n);
  const busiest=gpus.filter(g=>known(g.utilization)).reduce((best,g)=>!best||g.utilization>best.utilization?g:best,null);
  const dedicated=gpus.filter(g=>!g.memory_shared);
  const readings=dedicated.map(g=>({index:g.index,used:g.memory_used,total:g.memory_total,
    percent:known(g.memory_used)&&g.memory_used>=0&&known(g.memory_total)&&g.memory_total>0?100*g.memory_used/g.memory_total:null}));
  const highest=readings.filter(g=>known(g.percent)).reduce((best,g)=>!best||g.percent>best.percent?g:best,null);
  const complete=readings.length>0&&readings.every(g=>known(g.percent));
  const total=readings.length&&readings.every(g=>known(g.total)&&g.total>0)?readings.reduce((n,g)=>n+g.total,0):null;
  const used=complete?readings.reduce((n,g)=>n+g.used,0):null;
  return {busiest,highest,focused:gpus.find(g=>g.index===focusedIndex)||null,focusedMemory:readings.find(g=>g.index===focusedIndex)||null,complete,dedicated:readings.length,total:{used,total,percent:complete?100*used/total:null}};
}
function historySegments(rows,metric,gap) {
  const segments=[];let current=[];
  for(const row of rows) {
    const value=row[metric+'_max']??row[metric],stamp=row[metric+'_max_at']??row.timestamp;
    if(!Number.isFinite(value)||!Number.isFinite(stamp)){current=[];continue;}
    if(!current.length||stamp-current[current.length-1].stamp>gap) {
      current=[];segments.push(current);
    }
    current.push({stamp,value});
  }
  return segments;
}
function resetEventFilters(search,gpuOnly) {
  search.value='';gpuOnly.checked=false;
}
function readSettingsValues(form) {
  const values={thresholds:{}};
  for(const element of form.elements){
    if(!element.name)continue;
    const value=element.type==='checkbox'?element.checked:element.type==='number'?Number(element.value):element.value;
    if(element.name.startsWith('threshold_'))values.thresholds[element.name.slice(10)]=element.value===''?null:value;
    else values[element.name]=value;
  }
  return values;
}
function settingsPatch(values,baseline) {
  const patch={};
  for(const [key,value] of Object.entries(values)){
    if(key==='thresholds')continue;
    if(!Object.is(value,baseline[key]))patch[key]=value;
  }
  const thresholds={};
  for(const [key,value] of Object.entries(values.thresholds||{})){
    if(!Object.is(value,baseline.thresholds?.[key]))thresholds[key]=value;
  }
  if(Object.keys(thresholds).length)patch.thresholds=thresholds;
  return patch;
}
if(typeof module!=='undefined'&&module.exports)module.exports={SnapshotSelection,eventInspection,selectionTarget,historyIndex,processResource,gpuSummary,readSettingsValues,settingsPatch,historySegments,resetEventFilters,metricProcessSort,readLocation};
if(typeof document!=='undefined') {
const $ = (selector) => document.querySelector(selector);
const $$ = (selector) => [...document.querySelectorAll(selector)];
const esc = (value) => String(value ?? '').replace(/[&<>"']/g, (c) => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const finite = (n) => typeof n === 'number' && Number.isFinite(n);
const pct = (n) => finite(n) ? n.toFixed(1) : '—';
const size = (n) => { if (!finite(n)) return '—'; const units=['B','KiB','MiB','GiB','TiB']; let i=0; while (n>=1024 && i<units.length-1) {n/=1024;i++;} return `${n.toFixed(i ? 1 : 0)} ${units[i]}`; };
const max = (values) => values.filter(finite).length ? Math.max(...values.filter(finite)) : null;
const sum = (values) => values.filter(finite).length ? values.reduce((a,b) => a+(finite(b)?b:0),0) : null;
const state = {host:'local',view:'monitor',seconds:3600,metric:'cpu',series:[],range:null,live:null,at:null,selected:null,processes:[],offset:0,settings:null,hosts:[],events:[],eventHost:'',eventOffset:0,eventTotal:0,eventRequest:0,activeUnread:0,language:'zh-TW',generation:0,processRequest:0,historyRequest:0,selectionPending:false,pendingSelection:null,selectionPeak:false,selectedGpu:null,historyUntil:null,routeRestoring:false,errors:{}};
const eventSelection=new Set();
const words = {
  notifications:['通知','Notifications'],notificationHelp:['Vital 持續執行時，關閉頁面也能收到異常與恢復通知。','Receive alerts and recoveries with the page closed while Vital is running.'],notificationFormat:['傳送到','Send to'],notificationJSON:['自訂 webhook（JSON）','Custom webhook (JSON)'],notificationPlaceholder:['留空停用','Leave blank to disable'],saveAndTest:['儲存並測試','Save & test'],notificationDisabled:['未啟用','Off'],notificationIdle:['等待下一次事件','Waiting for the next event'],notificationSending:['傳送中…','Sending…'],notificationDelivered:['已送達','Delivered'],notificationFailed:['傳送失敗','Delivery failed'],
  skip:['跳至內容','Skip to content'],monitor:['監控','Monitor'],events:['事件','Events'],settings:['設定','Settings'],hosts:['主機','Hosts'],history:['歷史','History'],export:['匯出 CSV','Export CSV'],returnLive:['返回即時','Back to live'],sample:['歷史取樣','History sample'],storageNetwork:['磁碟與網路','Storage & network'],processes:['程序','Processes'],process:['程序','Process'],user:['使用者','User'],state:['狀態','Status'],previous:['上一頁','Previous'],next:['下一頁','Next'],activeOnly:['僅顯示進行中','Active only'],collection:['取樣與歷史','Collection & history'],language:['語言','Language'],refreshSeconds:['更新間隔（秒）','Refresh interval (seconds)'],recordSeconds:['記錄間隔（秒）','Record interval (seconds)'],retention:['保留天數','Retention (days)'],recordHistory:['記錄歷史','Record history'],alertRules:['警報條件','Alert rules'],enableAlerts:['啟用警報','Enable alerts'],sustainSeconds:['持續時間（秒）','Sustained for (seconds)'],gpuTemp:['GPU 溫度 °C','GPU temperature °C'],diskPercent:['磁碟使用率 %','Disk usage %'],gpuIdle:['GPU 閒置門檻 %','GPU idle threshold %'],idleSeconds:['占用 VRAM 且閒置（秒）','VRAM allocated while idle (seconds)'],save:['儲存','Save'],saved:['已儲存','Saved'],unsaved:['尚未儲存','Unsaved changes'],advanced:['進階設定','Advanced'],installGuide:['遠端安裝說明','Remote installation'],hostSetup:['遠端主機需可用 SSH 登入，並已安裝 Vital。','Use an SSH-enabled host with Vital installed.'],connectionDetails:['查看連線','Check connection'],sshHosts:['SSH 主機','SSH hosts'],addHost:['新增主機','Add host'],editHost:['編輯主機','Edit host'],hostName:['名稱','Name'],sshTarget:['SSH 連線','SSH target'],agentCommand:['Agent 指令','Agent command'],cancel:['取消','Cancel'],connect:['連線','Connect'],command:['命令','Command'],copy:['複製','Copy'],copied:['已複製','Copied'],copyManual:['請選取命令後複製','Select the command to copy'],online:['即時','Live'],offline:['離線','Offline'],connecting:['連線中','Connecting'],recording:['記錄中','Recording'],recordOff:['歷史已暫停','Recording paused'],noGPU:['未偵測到 GPU','No GPU detected'],noLiveData:['尚無即時資料','No live data'],shared:['共用系統 RAM','Shared system RAM'],threads:['執行緒','threads'],devices:['張','devices'],receive:['網路接收','Network receive'],send:['網路傳送','Network send'],read:['磁碟讀取','Disk read'],write:['磁碟寫入','Disk write'],noProcesses:['沒有符合條件的程序','No matching processes'],loading:['載入中…','Loading…'],search:['搜尋程序、PID、使用者','Search process, PID, user'],nameSort:['名稱 A–Z','Name A–Z'],allProcesses:['所有程序','All processes'],topProcesses:['歷史高用量與 GPU 程序','Recorded top consumers & GPU processes'],noHistory:['尚無取樣；記錄中','No samples yet; recording'],recordDisabled:['歷史記錄已關閉','History recording is off'],disabled:['停用','Off'],noEvents:['目前沒有事件','No events'],allHosts:['所有主機','All hosts'],eventSearch:['搜尋事件、程序或 PID','Search events, process or PID'],dateFrom:['開始日期','From'],dateUntil:['結束日期','To'],selectAll:['全選未讀','Select unread'],clearSelection:['清除選取','Clear selection'],dateOrder:['結束日期須在開始日期之後。','The end date must follow the start date.'],active:['進行中','Active'],resolved:['已恢復','Recovered'],ack:['標為已讀','Mark read'],acked:['已讀','Read'],viewSample:['回看','Inspect'],edit:['編輯','Edit'],remove:['移除','Remove'],noHosts:['尚未新增遠端主機','No remote hosts added'],close:['關閉','Close'],refresh:['重新整理','Refresh'],peak:['尖峰','Peak'],selectedTime:['回看時間','Snapshot'],parent:['父程序','Parent PID'],started:['啟動時間','Started'],priority:['優先權','Priority'],gpuMemory:['顯存','VRAM'],disconnected:['無法連線至 Vital，正在重新連線。','Cannot reach Vital. Reconnecting.'],stale:['資料已過期','Stale data'],error:['錯誤','Error'],threshold:['門檻','Threshold'],cpu:['CPU 持續高負載','Sustained CPU load'],memory:['RAM 接近滿載','RAM pressure'],gpu_memory:['VRAM 接近滿載','VRAM pressure'],gpu_temperature:['GPU 溫度過高','GPU temperature'],disk:['磁碟空間不足','Disk capacity'],gpu_idle:['GPU 占用顯存且閒置','GPU idle with VRAM allocated'],host_offline:['主機離線','Host offline'],duration:['持續','Duration'],navigation:['主要導覽','Main navigation'],processSort:['程序排序','Sort processes'],missingEventSample:['這個事件時間沒有歷史紀錄。','No history was recorded at this event time.'],total:['總量','Total'],available:['可用','Free'],highestKnown:['已知最高','Highest known'],current:['最新','Latest'],recoveredValue:['恢復時','At recovery'],filtersCleared:['已清除程序篩選，顯示事件當時用量。','Process filters cleared for this event.']
};
const t = (key) => words[key]?.[state.language==='en'?1:0] ?? key;
const time = (stamp,full=false) => finite(stamp) ? new Date(stamp*1000).toLocaleString(state.language,{...(full ? {month:'2-digit',day:'2-digit'}:{}),hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false}) : '—';
const colors = {cpu:'#69acff',memory:'#58e6ae',gpu:'#b19bff',gpu_memory:'#f1c574',disk:'#7bd1cf',temperature:'#ff8588'};
const names = {cpu:'CPU',memory:'RAM',gpu:'GPU',gpu_memory:'VRAM',disk:'Disk',temperature:'GPU °C'};
async function api(path, body) {
  const response = await fetch(path,{cache:'no-store',...(body===undefined?{}:{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)})});
  const data = await response.json();
  if (!response.ok) {const error=new Error(data.error || `${response.status}`);error.status=response.status;throw error;}
  return data;
}
function query(values={}) { return new URLSearchParams({host:state.host,...values}).toString(); }
function syncLocation(push=false) {
  if(state.routeRestoring)return;
  const p=new URLSearchParams();
  if(state.host!=='local')p.set('host',state.host);
  if(state.view!=='monitor')p.set('view',state.view);
  if(state.metric!=='cpu')p.set('metric',state.metric);
  if(state.seconds!==3600)p.set('seconds',state.seconds);
  if(state.at!==null){p.set('at',state.at);if(state.historyUntil!==null)p.set('until',state.historyUntil);}
  if(state.selectedGpu!==null)p.set('gpu_index',state.selectedGpu);
  if(state.view==='events'){
    p.set('event_host',state.eventHost||'*');
    for(const [id,key] of [['event-search','q'],['event-since','from'],['event-until','to']])if($('#'+id).value)p.set(key,$('#'+id).value);
    if($('#active-events').checked)p.set('active','1');
  }
  const target=location.pathname+(p.size?'?'+p.toString():'');
  if(target!==location.pathname+location.search)history[push?'pushState':'replaceState'](null,'',target);
}
async function restoreLocation() {
  const route=readLocation(location.search);state.routeRestoring=true;state.metric=route.metric;state.seconds=route.seconds;
  try{
    await switchHost(route.host,{at:route.at,until:route.until});
    if(route.at!==null)await selectSample(historyIndex(state.series,route.at,route.metric),route.at,{metric:route.metric,gpuIndex:route.gpuIndex});
    if(route.view==='events'){
      const p=new URLSearchParams(location.search),host=p.get('event_host');
      state.eventHost=host==='*'?'':host??route.host;
      $('#event-search').value=p.get('q')||'';$('#event-since').value=p.get('from')||'';$('#event-until').value=p.get('to')||'';
      $('#active-events').checked=p.get('active')==='1';
      await loadEvents();
    }
    showView(route.view);
  }finally{state.routeRestoring=false;syncLocation();}
}
function connectionMessage(error) {
  if(!error)return '';
  const hint=/Permission denied/i.test(error)?(state.language==='en'?'SSH sign-in failed. Check the username and SSH key.':'SSH 登入失敗，請檢查使用者名稱與 SSH 金鑰。'):
    /not found|not recognized/i.test(error)&&/vital/i.test(error)?(state.language==='en'?'Install Vital on the remote host or set its full command in Advanced.':'請在遠端主機安裝 Vital，或在進階設定填入完整指令。'):
    /Could not resolve|Name or service not known|getaddrinfo/i.test(error)?(state.language==='en'?'The host name could not be resolved. Check the SSH address or alias.':'主機名稱無法解析，請檢查 SSH 位址或別名。'):
    /Connection refused|timed out|unreachable/i.test(error)?(state.language==='en'?'Check that the host is online and SSH is reachable.':'請確認主機已開機，且 SSH 連線可用。'):'';
  return hint?hint+'\n'+error:error;
}
function renderBanner() {const text=(state.view==='monitor'?[state.errors.connection,state.errors.action,state.errors.history]:[state.errors.action]).filter(Boolean).join('\n');$('#error-banner').textContent=text;$('#error-banner').hidden=!text;}
function banner(message='',source='action') {state.errors[source]=message;renderBanner();}
function toast(message) { const el=$('#toast'); el.textContent=message; el.hidden=false; clearTimeout(toast.timer); toast.timer=setTimeout(()=>el.hidden=true,3000); }
function language() {
  document.documentElement.lang=state.language==='en'?'en':'zh-Hant'; document.title=`Vital · ${t('monitor')}`;
  $$('[data-i18n]').forEach(el=>el.textContent=t(el.dataset.i18n));
  $('#process-search').placeholder=t('search'); $('#process-search').setAttribute('aria-label',t('search'));
  $('#process-sort option[value="name"]').textContent=t('nameSort');
  $('.primary-nav').setAttribute('aria-label',t('navigation'));$('#process-sort').setAttribute('aria-label',t('processSort'));
  $('#mobile-host').setAttribute('aria-label',t('hosts')); $('#refresh').setAttribute('aria-label',t('refresh'));
  $('#add-host').setAttribute('aria-label',t('addHost')); $$('.close-dialog').filter(el=>el.classList.contains('icon-button')).forEach(el=>el.setAttribute('aria-label',t('close')));
  $$('[name^=threshold_]').forEach(el=>el.placeholder=t('disabled'));
  $('[name=notification_webhook_url]').placeholder=t('notificationPlaceholder');renderNotifications();
  $('#event-search').placeholder=t('eventSearch');$('#event-search').setAttribute('aria-label',t('eventSearch'));
  $('#timeline').setAttribute('aria-label',t('sample')); $('#history-chart').setAttribute('aria-label',t('history'));
}
function metrics(snapshot) {
  const sample=snapshot||{}, cpu=sample.cpu||{}, memory=sample.memory||{}, gpus=sample.gpus||[], summary=gpuSummary(gpus,state.selectedGpu), highest=summary.focusedMemory||summary.highest,busiest=summary.focused||summary.busiest;
  const values=[
    ['cpu',cpu.percent,`${cpu.logical??'—'} ${t('threads')} · ${finite(cpu.frequency_mhz)?(cpu.frequency_mhz/1000).toFixed(2)+' GHz':'—'}`,'CPU'],
    ['memory',memory.percent,`${size(memory.used)} / ${size(memory.total)}`,'RAM'],
    ['gpu',busiest?.utilization,gpus.length?`${gpus.length} ${t('devices')} · ${pct(busiest?.temperature)} °C`:t(snapshot?'noGPU':'noLiveData'),busiest?`GPU · ${busiest.index}`:'GPU'],
    ['gpu_memory',highest?.percent,highest?`${size(highest.used)} / ${size(highest.total)}`:summary.dedicated?'—':gpus.length?t('shared'):'—',highest?`VRAM · GPU ${highest.index}${summary.complete||summary.focusedMemory?'':' · '+t('highestKnown')}`:'VRAM']
  ];
  $('#metrics').innerHTML=values.map(([key,value,detail,label])=>`<button class="metric ${key} ${key===state.metric?'selected':''}" data-metric="${key}" aria-pressed="${key===state.metric}"><span class="metric-label">${esc(label)}<span>${state.at?t('history'):''}</span></span><div class="metric-number ${value>=95&&key!=='cpu'&&key!=='gpu'?'warning':''}">${pct(value)}<small>%</small></div><div class="metric-detail">${esc(detail)}</div>${key==='gpu_memory'&&summary.dedicated>1?`<div class="metric-total"><span>${t('total')} <strong>${pct(summary.total.percent)}%</strong></span><span>${size(summary.total.used)} / ${size(summary.total.total)}</span></div>`:''}<div class="metric-track"><span class="metric-fill" data-width="${Math.max(0,Math.min(100,value||0))}"></span></div></button>`).join('');
  $$('.metric-fill').forEach(el=>el.style.width=el.dataset.width+'%');
}
function renderResources(snapshot) {
  metrics(snapshot);
  const sample=snapshot||{},gpus=sample.gpus||[];
  $('#gpu-count').textContent=gpus.length?`${gpus.length} ${t('devices')}`:'';
  $('#gpu-cards').innerHTML=gpus.length?gpus.map(g=>`<div class="gpu-row ${g.index===state.selectedGpu?'selected':''}"><div class="gpu-head"><div class="gpu-name"><span class="gpu-index">${g.index}</span>${esc(g.name)}</div><span class="gpu-percent">${pct(g.utilization)}<small>%</small></span></div><div class="gpu-meter"><span data-width="${finite(g.memory_used)&&g.memory_total?Math.min(100,100*g.memory_used/g.memory_total):0}"></span></div><div class="gpu-metadata"><span>${g.memory_shared?t('shared'):`VRAM ${size(g.memory_used)} / ${size(g.memory_total)} · ${t('available')} ${size(finite(g.memory_used)&&finite(g.memory_total)?Math.max(0,g.memory_total-g.memory_used):null)}`}</span><span>${pct(g.temperature)} °C · ${pct(g.power_watts)} W</span></div></div>`).join(''):`<div class="empty-state">${t(snapshot?'noGPU':'noLiveData')}</div>`;
  $$('.gpu-meter span').forEach(el=>el.style.width=el.dataset.width+'%');
  const net=(sample.network||[]).filter(n=>n.up!==false), disks=sample.disk_throughput||{}, counters=[['receive',sum(net.map(n=>n.recv_rate))],['send',sum(net.map(n=>n.send_rate))],['read',disks.read_rate],['write',disks.write_rate]];
  $('#io-stats').innerHTML='<div class="io-counters">'+counters.map(([key,value])=>`<div class="io-counter"><span>${t(key)}</span><strong>${sample.timestamp?size(value):'—'}<small> /s</small></strong></div>`).join('')+'</div>'+(sample.disks||[]).slice(0,5).map(d=>`<div class="disk-row"><span class="disk-name" title="${esc(d.device)}">${esc(d.mountpoint||d.device)}</span><span class="disk-meter"><span data-width="${Math.min(100,d.percent||0)}"></span></span><span class="disk-size ${d.percent>=90?'warning':''}">${pct(d.percent)}% · ${size(d.free)}</span></div>`).join('');
  $$('.disk-meter span').forEach(el=>el.style.width=el.dataset.width+'%');
}
function renderHosts() {
  const selected=state.hosts.find(h=>h.id===state.host);
  $('#host-title').textContent=state.view==='monitor'?(selected?.name||state.host):t(state.view);
  $('#connection-status').hidden=state.view!=='monitor';$('#updated-time').hidden=state.view!=='monitor';$('#mobile-host').hidden=state.view!=='monitor';
  const status=selected?.status||'connecting';
  $('#connection-status').className='status '+(state.at?'historical':status); $('#connection-status').textContent=state.selectionPending?t('loading'):state.at?t('history'):t(status);
  $('#host-context').hidden=state.view!=='monitor'||!state.at;$('#host-context').textContent=state.at?time(state.at,true):'';
  $('#updated-time').textContent=time(selected?.last_seen);
  const focused=document.activeElement?.dataset.host;
  $('#host-list').innerHTML=state.hosts.map(h=>`<button class="host-button ${h.id===state.host?'active':''}" data-host="${esc(h.id)}" aria-pressed="${h.id===state.host}"><span class="dot ${h.status}"></span><span class="host-name">${esc(h.name)}</span><small>${finite(h.cpu)?Math.round(h.cpu)+'%':''}</small></button>`).join('');
  if(focused) $$('#host-list button').find(el=>el.dataset.host===focused)?.focus({preventScroll:true});
  const options=state.hosts.map(h=>`<option value="${esc(h.id)}">${esc(h.name)}${h.status==='offline'?' · '+t('offline'):''}</option>`).join('');
  if($('#mobile-host').innerHTML!==options) $('#mobile-host').innerHTML=options;
  $('#mobile-host').value=state.host;
}
function renderHistory() {
  const rows=state.series;
  $$('[data-seconds]').forEach(el=>el.classList.toggle('active',Number(el.dataset.seconds)===state.seconds));
  $('#chart-legend').innerHTML=Object.entries(names).map(([key,label])=>`<button class="legend-button ${state.metric===key?'active':''}" data-metric="${key}" aria-pressed="${state.metric===key}"><span class="legend-swatch" data-color="${colors[key]}"></span>${label}</button>`).join('');
  $$('.legend-swatch').forEach(el=>el.style.background=el.dataset.color);
  const end=state.range?.until||Date.now()/1000;
  const first=rows[0],firstPeaks=first?Object.keys(names).map(metric=>first[metric+'_max_at']).filter(finite):[];
  const start=rows.length?Math.min(first.timestamp,...firstPeaks,state.at??Infinity,end-30):(state.range?.since||end-state.seconds);
  state.chartStart=start; state.chartEnd=end;
  const chart=$('#history-chart'),style=getComputedStyle(chart);
  const width=Math.max(230,chart.clientWidth-parseFloat(style.paddingLeft)-parseFloat(style.paddingRight)||1000);
  const height=chart.clientHeight||210,temperature=state.metric==='temperature',ceiling=temperature?120:100;
  const left=temperature?43:36,right=width-12,top=12,bottom=height-18;
  state.chartLeft=left;state.chartWidth=width;state.chartPlotWidth=right-left;
  const x=stamp=>left+(right-left)*(stamp-start)/(end-start);
  const y=value=>bottom-(bottom-top)*Math.max(0,Math.min(ceiling,value))/ceiling;
  let svg=`<svg viewBox="0 0 ${width} ${height}" aria-hidden="true">`;
  for(const n of [0,ceiling*.25,ceiling*.5,ceiling*.75,ceiling])
    svg+=`<line class="gridline" x1="${left}" y1="${y(n)}" x2="${right}" y2="${y(n)}"/><text x="0" y="${y(n)+4}">${n}${temperature?'°C':'%'}</text>`;
  const displayed=temperature?['temperature']:Object.keys(names).filter(metric=>metric!=='temperature');
  const bucketWidth=state.range?(state.range.until-state.range.since)/360:0;
  const gap=Math.max(bucketWidth*3,(state.settings?.history_interval||5)*3);
  for(const metric of displayed) {
    const opacity=state.metric===metric?1:.35;
    for(const segment of historySegments(rows,metric,gap)){
      if(segment.length===1){
        const point=segment[0];svg+=`<circle cx="${x(point.stamp)}" cy="${y(point.value)}" r="2.5" fill="${colors[metric]}" opacity="${opacity}"/>`;
      }else{
        const path=segment.map((point,i)=>`${i?'L':'M'}${x(point.stamp).toFixed(2)},${y(point.value).toFixed(2)}`).join(' ');
        svg+=`<path d="${path}" fill="none" stroke="${colors[metric]}" stroke-width="${state.metric===metric?2.3:1.3}" opacity="${opacity}"/>`;
      }
    }
  }
  if(state.at){const selectedX=x(state.at);if(selectedX>=left&&selectedX<=right)svg+=`<line x1="${selectedX}" x2="${selectedX}" y1="${top}" y2="${bottom}" stroke="#d3e4ef" stroke-dasharray="3 3"/>`;}
  svg+='</svg>'; chart.innerHTML=svg;
  $('#chart-start').textContent=time(start,state.seconds>=86400); $('#chart-end').textContent=time(end,state.seconds>=86400);
  $('#chart-empty').textContent=rows.length?'':state.settings?.history_enabled===false?t('recordDisabled'):t('noHistory');
  $('#range-summary').textContent=rows.length?`${rows.reduce((n,r)=>n+(r.sample_count||1),0).toLocaleString()} ${state.language==='en'?'samples':'筆'}`:'';
  $('#timeline').disabled=!rows.length;$('#timeline').min=start;$('#timeline').max=end;$('#timeline').step='any';
  $('#timeline').value=state.pendingSelection?.at??state.at??end;
  $('#timeline').setAttribute('aria-valuetext',time(state.pendingSelection?.at??state.at??end,true));
  $('#export').href='/api/export.csv?'+query({seconds:state.seconds,until:end});
  $('#return-live').hidden=!state.at;
}
async function loadHistory() {
  const request=++state.historyRequest,generation=state.generation;
  const data=await api('/api/history?'+query({seconds:state.seconds,points:360,...(state.historyUntil===null?{}:{until:state.historyUntil})}));
  if(request!==state.historyRequest||generation!==state.generation)return;
  state.series=data.rows;state.range=data;renderHistory();
}
function renderSelectedSummary() {
  const summary=$('#selected-summary');
  summary.hidden=!state.at;
  if(!state.at){summary.textContent='';return;}
  const sample=state.selected||{},gpus=(sample.gpus||[]).filter(g=>state.selectedGpu===null||g.index===state.selectedGpu),value=({cpu:sample.cpu?.percent,memory:sample.memory?.percent,gpu:max(gpus.map(g=>g.utilization)),gpu_memory:gpuSummary(gpus).highest?.percent,disk:max((sample.disks||[]).map(d=>d.percent)),temperature:max(gpus.map(g=>g.temperature))})[state.metric];
  summary.innerHTML=`<span>${t('selectedTime')} <strong>${esc(time(state.at,true))}</strong></span><span>${state.selectionPeak?t('peak')+' ':''}${names[state.metric]}${state.selectedGpu!==null&&metricProcessSort(state.metric)==='gpu_memory'?' · GPU '+state.selectedGpu:''} <strong>${pct(value)}${state.metric==='temperature'?' °C':'%'}</strong></span>`;
}
function stateConnection(data) {
  const host=state.hosts.find(h=>h.id===state.host),age=host?.last_seen?(Date.now()/1000-host.last_seen):0;
  banner(data.storage_error||connectionMessage(host?.error)||(host?.status==='offline'?t('offline'):'')||(age>Math.max(20,(state.settings?.interval||1)*4)?`${t('stale')} · ${time(host.last_seen)}`:''),'connection');
}
const selection=new SnapshotSelection({
  onPending(pending,request){
    state.selectionPending=pending;state.pendingSelection=pending?request:null;
    $('#view-monitor').classList.toggle('selection-loading',pending);$('#view-monitor').setAttribute('aria-busy',String(pending));
    if(pending){state.processRequest++;$('#timeline').value=request.at??state.chartEnd;$('#selected-summary').hidden=false;$('#selected-summary').textContent=t('loading')+(finite(request.at)?' '+time(request.at,true):'');}
    else{renderSelectedSummary();renderHistory();}
    renderHosts();
  },
  onCommit({snapshot,processes},request){
    banner('');state.at=request.live?null:snapshot.snapshot.timestamp;state.selected=request.live?null:snapshot.snapshot;state.selectionPeak=request.peak;state.selectedGpu=request.live?null:request.gpuIndex??null;
    if(request.live){state.live=snapshot.snapshot;state.hosts=snapshot.hosts;state.historyUntil=null;stateConnection(snapshot);}
    else if(state.historyUntil===null)state.historyUntil=state.range?.until??null;
    state.metric=request.metric;state.offset=0;
    $('#process-sort').value=request.sort;
    renderResources(state.selected||state.live);renderHistory();renderProcesses(request.live&&!state.live?{rows:[],total:0,timestamp:null}:processes);
    renderSelectedSummary();syncLocation();
  }
});
async function selectSample(index,at=null,{exact=at!==null,metric=state.metric,gpuIndex=null}={}) {
  if(!state.series.length&&at===null)return;
  const row=state.series[Math.max(0,Math.min(state.series.length-1,index))],selectedAt=at??row[metric+'_max_at']??row.timestamp;
  const request={host:state.host,at:selectedAt,metric,gpuIndex,peak:at===null,exact,sort:metricProcessSort(metric)};
  try{return await selection.load(request,{
    snapshot:()=>api('/api/snapshot?'+query({host:request.host,at:request.at})),
    processes:()=>api('/api/processes?'+query({host:request.host,at:request.at,...(gpuIndex!==null&&request.sort==='gpu_memory'?{gpu_index:gpuIndex}:{}),sort:request.sort,q:$('#process-search').value,gpu:$('#gpu-only').checked?'1':'0',offset:0,limit:25}))
  });}catch(error){if(error.code==='NO_EVENT_SAMPLE'||error.status===404)throw new Error(t('missingEventSample'));throw error;}
}
async function backToLive() {
  clearTimeout(timelineTimer);
  const request={host:state.host,at:null,metric:state.metric,sort:$('#process-sort').value,live:true};
  const committed=await selection.load(request,{
    snapshot:()=>api('/api/state?'+query({host:request.host})),
    processes:()=>api('/api/processes?'+query({host:request.host,sort:request.sort,q:$('#process-search').value,gpu:$('#gpu-only').checked?'1':'0',offset:0,limit:25}))
  });
  if(committed)await loadHistory();
  return committed;
}
async function inspectEvent(event) {
  const target=eventInspection(event);
  clearTimeout(searchTimer);clearTimeout(timelineTimer);
  const filtered=$('#process-search').value||$('#gpu-only').checked;
  resetEventFilters($('#process-search'),$('#gpu-only'));
  if(!await switchHost(target.host,{at:target.at}))return;
  state.metric=names[target.metric]?target.metric:'cpu';showView('monitor');
  if(await selectSample(historyIndex(state.series,target.at,state.metric),target.at,{exact:event.rule!=='host_offline',gpuIndex:target.gpuIndex??null})&&filtered)toast(t('filtersCleared'));
}
async function loadState() {
  const generation=state.generation, data=await api('/api/state?'+query());
  if(generation!==state.generation)return;
  if(data.language!==state.language){state.language=data.language;language();}
  if(state.host==='local'&&data.host!=='local'){
    if(state.eventHost==='local')state.eventHost=data.host;
    state.host=data.host;renderEvents();
  }
  state.hosts=data.hosts;state.live=data.snapshot;renderHosts();
  if(!state.at&&!state.selectionPending)renderResources(state.live);
  $('#recording-label').textContent=data.recording?t('recording'):t('recordOff');
  $('.record-dot').classList.toggle('offline',!data.recording);
  stateConnection(data);
  if(data.notifications)renderNotifications(data.notifications);
}
async function loadProcesses() {
  if(state.selectionPending)return;
  const generation=state.generation,request=++state.processRequest;
  const args={q:$('#process-search').value,sort:$('#process-sort').value,offset:state.offset,limit:25,gpu:$('#gpu-only').checked?'1':'0'};
  if(state.at)args.at=state.at;
  if(state.selectedGpu!==null&&metricProcessSort(state.metric)==='gpu_memory')args.gpu_index=state.selectedGpu;
  const data=await api('/api/processes?'+query(args));
  if(generation!==state.generation||request!==state.processRequest)return;
  if(state.offset>=data.total&&state.offset>0){state.offset=Math.max(0,Math.floor((data.total-1)/25)*25);return loadProcesses();}
  renderProcesses(data);
}
function updateProcessResource() {
  const device=$('#device-filter'),active=state.selectedGpu!==null&&metricProcessSort(state.metric)==='gpu_memory';
  device.hidden=!active;device.textContent=active?`GPU ${state.selectedGpu} ×`:'';
  device.setAttribute('aria-label',state.language==='en'?`Clear GPU ${state.selectedGpu} filter`:`清除 GPU ${state.selectedGpu} 篩選`);
  $('.process-panel').dataset.resource=processResource($('#process-sort').value,state.metric);
}
function renderProcesses(data) {
  updateProcessResource();
  state.processes=data.rows;
  const focused=document.activeElement?.dataset.pid;
  $('#process-rows').innerHTML=data.rows.length?data.rows.map(p=>`<tr data-process="${p.pid}"><td><button class="process-name" data-pid="${p.pid}" title="${esc(p.name)}">${esc(p.name||'—')}</button></td><td class="muted">${p.pid}</td><td class="cpu-value">${pct(p.cpu)}%</td><td class="table-number">${size(p.memory)}</td><td class="table-number">${finite(p.gpu_memory)?size(p.gpu_memory):'—'}</td><td class="muted">${esc(p.user||'—')}</td><td class="muted">${esc(processStatus(p.status))}</td></tr>`).join(''):`<tr><td class="empty-cell" colspan="7">${t(state.at||finite(data.timestamp)?'noProcesses':'noLiveData')}</td></tr>`;
  if(focused)$$('.process-name').find(el=>el.dataset.pid===focused)?.focus({preventScroll:true});
  $('#process-count').textContent=data.total.toLocaleString(); $('#page-number').textContent=`${Math.floor(state.offset/25)+1} / ${Math.max(1,Math.ceil(data.total/25))}`;
  $('#previous').disabled=state.offset===0;$('#next').disabled=state.offset+25>=data.total;
  $('#process-description').textContent=state.at?t('topProcesses'):finite(data.timestamp)?`${t('allProcesses')} · ${time(data.timestamp)}`:'';
}
function processStatus(status) {
  if(state.language==='en')return status||'—';
  return ({running:'執行中',sleeping:'睡眠',idle:'閒置',stopped:'已暫停','disk-sleep':'磁碟等待',zombie:'殭屍',dead:'已結束',suspended:'已暫停'})[status]||status||'—';
}
function detail(pid) {
  const p=state.processes.find(row=>row.pid===pid);if(!p)return;
  $('#detail-name').textContent=p.name||'—';$('#detail-pid').textContent=`PID ${p.pid}`;
  const entries=[[t('user'),p.user],[t('state'),processStatus(p.status)],['CPU',pct(p.cpu)+'%'],['RAM',size(p.memory)],['VRAM',finite(p.gpu_memory)?size(p.gpu_memory):'—'],[t('threads'),p.threads],[t('parent'),p.ppid],[t('priority'),p.nice],[t('started'),time(p.create_time,true)]];
  $('#detail-properties').innerHTML=entries.map(([label,value])=>`<dt>${esc(label)}</dt><dd>${esc(value??'—')}</dd>`).join('');
  $('#detail-command').textContent=p.command||p.name||'—';$('#copy-result').textContent='';$('#process-dialog').showModal();
}
function eventTitle(event) {const resource=event.rule.startsWith('gpu')?'GPU '+(event.context?.index??''):['total','system','host'].includes(event.resource)?'':event.resource;return words[event.rule]?`${t(event.rule)}${resource?' · '+resource:''}`:event.title;}
function renderEvents() {
  const active=state.activeUnread;
  $('#event-count').textContent=active;$('#event-count').hidden=!active;
  const hostNames=new Map([...state.events.map(e=>[e.host_id,e.host_id]),...state.hosts.map(h=>[h.id,h.name])]);
  const scope=$('#event-host'),options=`<option value="">${t('allHosts')}</option>`+[...hostNames].map(([id,name])=>`<option value="${esc(id)}">${esc(name)}</option>`).join('');
  if(scope.innerHTML!==options)scope.innerHTML=options;
  scope.value=state.eventHost;scope.setAttribute('aria-label',t('hosts'));
  const rows=state.events.filter(e=>(!state.eventHost||e.host_id===state.eventHost)&&(!$('#active-events').checked||e.status==='active')).sort((a,b)=>{const rank=e=>e.status!=='active'?0:e.acknowledged?1:e.severity==='critical'?3:2;return rank(b)-rank(a)||b.started_at-a.started_at;});
  $('#events-list').innerHTML=rows.length?rows.map(e=>{
    const ctx=e.context||{}, processes=ctx.processes||ctx.top_processes||[], culprit=processes[0]||ctx.process||null;
    const detail=ctx.error||(culprit?`${culprit.name||''} · PID ${culprit.pid}${finite(culprit.cpu)?' · CPU '+pct(culprit.cpu)+'%':''} · ${e.rule.startsWith('gpu')?'VRAM':'RAM'} ${size(culprit.memory)}`:'');
    return `<article class="panel event-card ${e.status} ${e.severity}"><label class="event-marker"><input type="checkbox" data-select-event="${e.id}" aria-label="${esc(eventTitle(e)+' · '+time(e.started_at,true))}" ${eventSelection.has(e.id)?'checked':''} ${e.acknowledged?'disabled':''}><span class="dot"></span></label><div><div class="event-title">${esc(eventTitle(e))}</div><div class="event-meta"><span>${esc(state.hosts.find(h=>h.id===e.host_id)?.name||e.host_id)}</span><span>${time(e.started_at,true)}</span><span>${t(e.status)}</span>${finite(e.value)&&e.rule!=='host_offline'?`<span>${t('peak')} ${pct(e.peak_value??e.value)}${e.rule==='gpu_temperature'?' °C':'%'} · ${t(e.status==='resolved'?'recoveredValue':'current')} ${pct(e.value)}${e.rule==='gpu_temperature'?' °C':'%'} · ${t('threshold')} ${pct(e.threshold)}</span>`:''}${e.acknowledged?`<span>${t('acked')}</span>`:''}</div>${detail?`<div class="event-context">${esc(detail)}</div>`:''}</div><div class="event-actions"><button class="text-button" data-inspect-event="${e.id}">${t('viewSample')}</button>${!e.acknowledged?`<button class="text-button" data-ack="${e.id}">${t('ack')}</button>`:''}</div></article>`;
  }).join(''):`<div class="panel empty-state">${t('noEvents')}</div>`;
  updateEventSelection();
  $('#events-result-count').textContent=state.eventTotal?`${state.eventOffset+1}–${state.eventOffset+rows.length} / ${state.eventTotal}`:'0';
  $('#events-previous').disabled=state.eventOffset===0;
  $('#events-next').disabled=state.eventOffset+state.events.length>=state.eventTotal;
}
function updateEventSelection() {
  const available=state.events.filter(e=>!e.acknowledged),ids=new Set(available.map(e=>e.id));
  for(const id of eventSelection)if(!ids.has(id))eventSelection.delete(id);
  $('#select-events').disabled=!available.length;
  $('#select-events').textContent=eventSelection.size&&eventSelection.size===available.length?t('clearSelection'):t('selectAll');
  $('#ack-events').disabled=!eventSelection.size;
  $('#ack-events').textContent=t('ack')+(eventSelection.size?' ('+eventSelection.size+')':'');
}
function eventParameters() {
  const p=new URLSearchParams({limit:100,offset:state.eventOffset});
  if(state.eventHost)p.set('host',state.eventHost);
  const q=$('#event-search').value.trim();if(q)p.set('q',q);
  const since=$('#event-since').value,until=$('#event-until').value;
  $('#event-until').setCustomValidity(since&&until&&until<since?t('dateOrder'):'');
  if(!$('#event-until').reportValidity())return null;
  if(since)p.set('since',new Date(since+'T00:00:00').getTime()/1000);
  if(until)p.set('until',new Date(until+'T23:59:59.999').getTime()/1000);
  if($('#active-events').checked)p.set('active','1');
  return p;
}
async function loadEvents() {
  const parameters=eventParameters();if(parameters===null)return;
  const request=++state.eventRequest;$('#events-list').setAttribute('aria-busy','true');
  try{
    const data=await api('/api/events?'+parameters);
    if(request!==state.eventRequest)return;
    state.events=data.events;state.eventTotal=data.total??data.events.length;
    state.activeUnread=data.active_unread??data.events.filter(e=>e.status==='active'&&!e.acknowledged).length;
    if(state.eventOffset>=state.eventTotal&&state.eventOffset>0){state.eventOffset=Math.max(0,Math.floor((state.eventTotal-1)/100)*100);return loadEvents();}
    renderEvents();
  }finally{if(request===state.eventRequest)$('#events-list').setAttribute('aria-busy','false');}
}
function changeEventFilters() {
  state.eventOffset=0;eventSelection.clear();syncLocation();loadEvents().catch(e=>banner(e.message));
}
function updateNotificationAction(){
  $('#notification-test').disabled=Boolean(state.settingsSaving)||!$('[name=notification_webhook_url]').value.trim();
}
function renderNotifications(data=state.notifications){
  if(data)state.notifications=data;
  const current=data||{status:'disabled'},status=state.notificationTesting?'sending':current.status;
  const keys={disabled:'notificationDisabled',idle:'notificationIdle',sending:'notificationSending',delivered:'notificationDelivered',failed:'notificationFailed'};
  const result=$('#notification-result');
  result.textContent=t(keys[status]||'notificationIdle')+(status==='delivered'&&finite(current.last_sent_at)?' · '+time(current.last_sent_at,true):'')+(status==='failed'&&current.last_error?' · '+current.last_error:'');
  result.classList.toggle('critical',status==='failed');
  result.classList.toggle('delivered',status==='delivered');
}
async function loadSettings(){state.settings=await api('/api/settings');state.language=state.settings.language;language();fillSettings();renderConfiguredHosts();}
function fillSettings(){const form=$('#settings-form');for(const element of form.elements){if(!element.name)continue;const value=element.name.startsWith('threshold_')?state.settings.thresholds[element.name.slice(10)]:state.settings[element.name];if(element.type==='checkbox')element.checked=Boolean(value);else element.value=value??'';}state.settingsBaseline=readSettingsValues(form);updateNotificationAction();}
function renderConfiguredHosts(){const hosts=state.settings?.fleet||[];$('#configured-hosts').innerHTML=hosts.length?hosts.map(h=>`<div class="configured-host"><div><strong>${esc(h.name)}</strong><code>${esc(h.target)}</code></div><div class="configured-actions"><button class="text-button" data-connect-host="${esc(h.id)}">${t('connectionDetails')}</button><button class="text-button" data-edit-host="${esc(h.id)}">${t('edit')}</button><button class="text-button danger-button" data-remove-host="${esc(h.id)}">${t('remove')}</button></div></div>`).join(''):`<div class="empty-state">${t('noHosts')}</div>`;}
function hostDialog(id=null){const host=state.settings?.fleet.find(h=>h.id===id);const form=$('#host-form');form.reset();form.elements.id.value=id||'';for(const key of ['name','target','command'])if(host)form.elements[key].value=host[key];$('#host-advanced').open=Boolean(host&&host.command!=='vital --agent --interval 2');$('#host-dialog-title').textContent=t(id?'editHost':'addHost');$('#host-error').textContent='';$('#host-dialog').showModal();}
function showView(view){state.view=view;syncLocation(true);renderBanner();renderHosts();$$('.view').forEach(el=>el.hidden=el.id!=='view-'+view);$$('[data-view]').forEach(el=>el.classList.toggle('active',el.dataset.view===view));if(view==='monitor')renderHistory();if(view==='settings')loadSettings().catch(e=>banner(e.message));if(view==='events')loadEvents().catch(e=>banner(e.message));}
async function switchHost(id,{at=null,until=null}={}){
  clearTimeout(timelineTimer);banner('');banner('','history');selection.cancel();state.host=id;state.eventHost=id;state.eventOffset=0;eventSelection.clear();renderEvents();const generation=++state.generation;
  state.at=null;state.selected=null;state.selectedGpu=null;state.live=null;state.offset=0;state.series=[];state.range=null;
  state.historyUntil=until??(at===null?null:Math.min(Date.now()/1000,at+state.seconds/2));
  renderSelectedSummary();renderResources(null);renderProcesses({rows:[],total:0,timestamp:null});renderHistory();renderHosts();
  await Promise.all([loadState(),loadHistory(),loadProcesses(),loadEvents()]);
  return generation===state.generation;
}
async function refresh(){try{await loadState();if(state.view==='monitor')await loadProcesses();}catch(error){banner(`${t('disconnected')} ${error.message}`,'connection');$('#connection-status').className='status offline';$('#connection-status').textContent=t('offline');}}
document.addEventListener('click', async(event)=>{
  const target=event.target.closest('button,a');if(!target)return;
  try {
    if(target.dataset.view)showView(target.dataset.view);
    if(target.dataset.host){if(await switchHost(target.dataset.host))syncLocation(true);}
    if(target.dataset.metric){
      const metric=target.dataset.metric,{at,exact}=selectionTarget(state),gpuIndex=state.pendingSelection?.gpuIndex??state.selectedGpu;
      if(at!==null)await selectSample(historyIndex(state.series,at,metric),at,{metric,exact,gpuIndex});
      else{state.metric=metric;if(state.pendingSelection?.live)state.pendingSelection.metric=metric;metrics(state.live);renderHistory();$('#process-sort').value=metricProcessSort(metric);state.offset=0;updateProcessResource();await loadProcesses();syncLocation();}
    }
    if(target.dataset.seconds){const {at}=selectionTarget(state);state.seconds=Number(target.dataset.seconds);state.historyUntil=at===null?null:Math.min(Date.now()/1000,at+state.seconds/2);$$('[data-seconds]').forEach(el=>el.classList.toggle('active',el===target));await loadHistory();syncLocation();}
    if(target.dataset.ack){await api(`/api/events/${target.dataset.ack}/ack`,{});eventSelection.delete(Number(target.dataset.ack));await loadEvents();}
    if(target.dataset.inspectEvent){const e=state.events.find(e=>e.id===Number(target.dataset.inspectEvent));if(e)await inspectEvent(e);}
    if(target.dataset.connectHost){await switchHost(target.dataset.connectHost);showView('monitor');}
    if(target.dataset.editHost)hostDialog(target.dataset.editHost);
    if(target.dataset.removeHost){const id=target.dataset.removeHost;state.settings=await api('/api/settings',{fleet:state.settings.fleet.filter(h=>h.id!==id)});renderConfiguredHosts();if(state.host===id)await switchHost('local');else await loadState();syncLocation();toast(t('saved'));}
    if(target.classList.contains('close-dialog'))target.closest('dialog').close();
  }catch(error){banner(error.message);}
});
$('#process-rows').addEventListener('click',event=>{const row=event.target.closest('[data-process]');if(row)detail(Number(row.dataset.process));});
$('#mobile-host').addEventListener('change',async()=>{try{if(await switchHost($('#mobile-host').value))syncLocation(true);}catch(error){banner(error.message);}});
$('#refresh').addEventListener('click',()=>Promise.all([refresh(),loadHistory(),loadEvents()]).catch(e=>banner(e.message)));
$('#return-live').addEventListener('click',()=>backToLive().catch(e=>banner(e.message)));
$('#previous').addEventListener('click',()=>{state.offset=Math.max(0,state.offset-25);loadProcesses().catch(e=>banner(e.message));});
$('#next').addEventListener('click',()=>{state.offset+=25;loadProcesses().catch(e=>banner(e.message));});
let searchTimer;
$('#process-search').addEventListener('input',()=>{clearTimeout(searchTimer);state.offset=0;searchTimer=setTimeout(()=>loadProcesses().catch(e=>banner(e.message)),180);});
for(const id of ['process-sort','gpu-only'])$('#'+id).addEventListener('change',()=>{state.offset=0;loadProcesses().catch(e=>banner(e.message));});
$('#active-events').addEventListener('change',changeEventFilters);
$('#event-host').addEventListener('change',()=>{state.eventHost=$('#event-host').value;changeEventFilters();});
let eventSearchTimer;
$('#event-search').addEventListener('input',()=>{clearTimeout(eventSearchTimer);eventSearchTimer=setTimeout(changeEventFilters,180);});
for(const id of ['event-since','event-until'])$('#'+id).addEventListener('change',changeEventFilters);
$('#events-previous').addEventListener('click',()=>{state.eventOffset=Math.max(0,state.eventOffset-100);eventSelection.clear();loadEvents().catch(e=>banner(e.message));});
$('#events-next').addEventListener('click',()=>{state.eventOffset+=100;eventSelection.clear();loadEvents().catch(e=>banner(e.message));});
$('#events-list').addEventListener('change',event=>{const box=event.target.closest('[data-select-event]');if(!box)return;const id=Number(box.dataset.selectEvent);if(box.checked)eventSelection.add(id);else eventSelection.delete(id);updateEventSelection();});
$('#select-events').addEventListener('click',()=>{
  const available=state.events.filter(e=>!e.acknowledged);
  if(eventSelection.size===available.length)eventSelection.clear();else for(const event of available)eventSelection.add(event.id);
  renderEvents();
});
$('#ack-events').addEventListener('click',async()=>{
  $('#ack-events').disabled=true;
  try{for(const id of [...eventSelection]){await api('/api/events/'+id+'/ack',{});eventSelection.delete(id);}}
  catch(error){banner(error.message);}
  finally{await loadEvents().catch(e=>banner(e.message));}
});
$('#device-filter').addEventListener('click',()=>{state.selectedGpu=null;state.offset=0;renderResources(state.selected||state.live);renderSelectedSummary();syncLocation();loadProcesses().catch(e=>banner(e.message));});
$('#add-host').addEventListener('click',()=>hostDialog());$('#settings-add-host').addEventListener('click',()=>hostDialog());
$('#copy-command').addEventListener('click',async()=>{try{await navigator.clipboard.writeText($('#detail-command').textContent);$('#copy-result').textContent=t('copied');}catch{const selection=getSelection(),range=document.createRange();range.selectNodeContents($('#detail-command'));selection.removeAllRanges();selection.addRange(range);$('#copy-result').textContent=t('copyManual');}});
let timelineTimer;
$('#timeline').addEventListener('input',()=>{clearTimeout(timelineTimer);timelineTimer=setTimeout(()=>selectSample(historyIndex(state.series,Number($('#timeline').value),state.metric)).catch(e=>banner(e.message)),100);});
$('#history-chart').addEventListener('click',event=>{if(!state.series.length)return;const rect=$('#history-chart svg').getBoundingClientRect(),fraction=Math.max(0,Math.min(1,((event.clientX-rect.left)/rect.width*state.chartWidth-state.chartLeft)/state.chartPlotWidth)),stamp=state.chartStart+fraction*(state.chartEnd-state.chartStart);selectSample(historyIndex(state.series,stamp,state.metric)).catch(e=>banner(e.message));});
$('#history-chart').addEventListener('keydown',event=>{if(!['ArrowLeft','ArrowRight','Home','End'].includes(event.key)||!state.series.length)return;event.preventDefault();let index=historyIndex(state.series,Number($('#timeline').value),state.metric);index=event.key==='Home'?0:event.key==='End'?state.series.length-1:index+(event.key==='ArrowRight'?1:-1);selectSample(Math.max(0,Math.min(state.series.length-1,index))).catch(e=>banner(e.message));});
for(const event of ['input','change'])$('#settings-form').addEventListener(event,()=>{
  if(state.settingsBaseline)$('#settings-result').textContent=Object.keys(settingsPatch(readSettingsValues($('#settings-form')),state.settingsBaseline)).length?t('unsaved'):'';
  updateNotificationAction();
});
async function saveSettings(testNotification=false){
  const form=$('#settings-form');if(state.settingsSaving||!form.reportValidity())return;
  state.settingsSaving=true;$('#settings-result').textContent='';
  const buttons=$$('#settings-form button');for(const button of buttons)button.disabled=true;
  try{const patch=settingsPatch(readSettingsValues(form),state.settingsBaseline);
    state.settings=Object.keys(patch).length?await api('/api/settings',patch):await api('/api/settings');
    state.language=state.settings.language;language();fillSettings();renderConfiguredHosts();$('#settings-result').textContent=t('saved');await loadState();renderResources(state.selected||state.live);renderHistory();renderSelectedSummary();renderEvents();await loadProcesses();
    if(testNotification){state.notificationTesting=true;renderNotifications();state.notifications=await api('/api/notifications/test',{});}
  }catch(error){
    if(state.notificationTesting)state.notifications={...state.notifications,status:'failed',last_error:error.message};
    else $('#settings-result').textContent=error.message;
  }finally{
    state.settingsSaving=false;state.notificationTesting=false;
    for(const button of buttons)button.disabled=false;
    updateNotificationAction();renderNotifications();
  }
}
$('#settings-form').addEventListener('submit',event=>{event.preventDefault();saveSettings();});
$('#notification-test').addEventListener('click',()=>saveSettings(true));
$('#host-form').addEventListener('submit',async(event)=>{
  event.preventDefault();const form=event.target,button=event.submitter;button.disabled=true;$('#host-error').textContent='';
  try{const host=Object.fromEntries(new FormData(form));if(!host.id){const base=host.name.replace(/[^a-zA-Z0-9_.-]/g,'-').replace(/^-+|-+$/g,'').slice(0,48)||'host';let id=base==='local'?'host':base,n=2;while(state.settings.fleet.some(h=>h.id===id))id=base+'-'+n++;host.id=id;}
    const fleet=[...state.settings.fleet.filter(h=>h.id!==host.id),host];state.settings=await api('/api/settings',{fleet});$('#host-dialog').close();renderConfiguredHosts();await switchHost(host.id);showView('monitor');
  }catch(error){$('#host-error').textContent=error.message;}finally{button.disabled=false;}
});
window.addEventListener('popstate',()=>restoreLocation().catch(e=>banner(e.message)));
let resizeFrame;
window.addEventListener('resize',()=>{cancelAnimationFrame(resizeFrame);resizeFrame=requestAnimationFrame(renderHistory);});
async function poll(){if(!document.hidden)await refresh();setTimeout(poll,Math.max(1000,(state.settings?.interval||1)*1000));}
async function pollHistory(){if(!document.hidden){try{await Promise.all([loadHistory(),loadEvents()]);banner('','history');}catch(error){banner(error.message,'history');}}setTimeout(pollHistory,8000);}
(async()=>{language();renderResources(null);renderHistory();try{await loadSettings();await restoreLocation();await loadEvents();}catch(error){banner(error.message);}setTimeout(poll,1500);setTimeout(pollHistory,8000);})();

}
