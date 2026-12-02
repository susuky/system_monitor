'use strict';
// Run the shipped UI against tests/web_fixture.py without connecting to a real host.
// Node 22+ supplies WebSocket; Chromium is supplied by the developer or CI.
const assert = require('node:assert/strict');
const {spawn} = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');

const config = JSON.parse(process.argv[2] || '{}');
assert.ok(config.url && config.chrome, 'Provide the fixture URL and Chromium executable');
const width = Number(config.width || 1280);
const height = Number(config.height || 900);
const mobile = width < 600;
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));

async function eventually(check, label, milliseconds = 10000) {
  const deadline = Date.now() + milliseconds;
  let last;
  do {
    last = await check();
    if (last) return last;
    await delay(50);
  } while (Date.now() < deadline);
  throw new Error('Timed out: ' + label);
}

class Protocol {
  constructor(socket) {
    this.socket = socket;
    this.next = 0;
    this.pending = new Map();
    this.listeners = new Set();
    socket.addEventListener('message', event => {
      const message = JSON.parse(String(event.data));
      if (message.id) {
        const request = this.pending.get(message.id);
        if (!request) return;
        this.pending.delete(message.id);
        clearTimeout(request.timer);
        if (message.error) request.reject(new Error(message.error.message));
        else request.resolve(message.result);
      } else {
        for (const listener of this.listeners) listener(message);
      }
    });
    socket.addEventListener('close', () => {
      for (const request of this.pending.values()) {
        clearTimeout(request.timer);
        request.reject(new Error('Chromium connection closed'));
      }
      this.pending.clear();
    });
  }
  call(method, params = {}, sessionId) {
    const id = ++this.next;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error('CDP timed out: ' + method));
      }, 10000);
      this.pending.set(id, {resolve, reject, timer});
      this.socket.send(JSON.stringify({id, method, params, ...(sessionId ? {sessionId} : {})}));
    });
  }
}

(async () => {
  const profile = await fs.mkdtemp(path.join(os.tmpdir(), 'vital-browser-test-'));
  const args = [
    '--headless=new', '--disable-gpu', '--remote-debugging-port=0',
    '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
    '--user-data-dir=' + profile, '--window-size=' + width + ',' + height,
    ...(process.getuid?.() === 0 ? ['--no-sandbox'] : []), 'about:blank'
  ];
  let chrome, protocol, exited = false, lastState = null;
  let chromeLog = '';
  try {
    chrome = spawn(config.chrome, args, {stdio:['ignore','ignore','pipe'], windowsHide:true});
    const exit = new Promise(resolve => chrome.once('exit', (code, signal) => {
      exited = true;
      resolve({code, signal});
    }));
    let spawnError;
    chrome.on('error', error => { spawnError = error; });
    chrome.stderr.on('data', chunk => { chromeLog = (chromeLog + chunk).slice(-5000); });
    const endpoint = await eventually(async () => {
      if (spawnError) throw spawnError;
      if (exited) throw new Error('Chromium exited before startup: ' + chromeLog);
      try {
        const [port, endpointPath] = (await fs.readFile(path.join(profile, 'DevToolsActivePort'), 'utf8')).trim().split(/\r?\n/);
        return port && endpointPath ? 'ws://127.0.0.1:' + port + endpointPath : null;
      } catch (error) {
        if (!['ENOENT','EBUSY'].includes(error.code)) throw error;
        return null;
      }
    }, 'isolated Chromium startup');
    const socket = new WebSocket(endpoint);
    await new Promise((resolve, reject) => {
      socket.addEventListener('open', resolve, {once:true});
      socket.addEventListener('error', reject, {once:true});
    });
    protocol = new Protocol(socket);
    const {targetId} = await protocol.call('Target.createTarget', {url:'about:blank'});
    const {sessionId} = await protocol.call('Target.attachToTarget', {targetId, flatten:true});
    const command = (method, params) => protocol.call(method, params, sessionId);
    const errors = [], failedRequests = [], expectedMissingHistory = [], expectedNotificationFailures = [];
    protocol.listeners.add(message => {
      if (message.sessionId !== sessionId) return;
      if (message.method === 'Runtime.exceptionThrown') {
        const detail = message.params.exceptionDetails;
        errors.push(detail.exception?.description || detail.text);
      }
      if (message.method === 'Network.responseReceived') {
        const response = message.params.response;
        if (response.url.startsWith(config.url) && response.status >= 400) {
          const url = new URL(response.url);
          if (response.status===404 && url.pathname==='/api/snapshot' && url.searchParams.get('host')==='empty-node') {
            expectedMissingHistory.push({url:response.url, status:response.status});
          } else if(response.status===502 && url.pathname==='/api/notifications/test'){
            expectedNotificationFailures.push({status:response.status});
          } else failedRequests.push({url:response.url, status:response.status});
        }
      }
    });
    await command('Page.enable');
    await command('Runtime.enable');
    await command('Network.enable');
    await command('Emulation.setDeviceMetricsOverride', {
      width, height, deviceScaleFactor:1, mobile,
      screenWidth:width, screenHeight:height
    });
    if (mobile) await command('Emulation.setTouchEmulationEnabled', {enabled:true, maxTouchPoints:1});
    const evaluate = async expression => {
      const result = await command('Runtime.evaluate', {expression, returnByValue:true, awaitPromise:true});
      if (result.exceptionDetails) {
        throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
      }
      return result.result.value;
    };
    const state = async () => {
      lastState = await evaluate("(() => { const q=s=>document.querySelector(s), text=s=>q(s)?.textContent.trim()||''; return {host:text('#host-title'),hostId:q('#mobile-host')?.value,status:text('#connection-status'),statusClass:q('#connection-status')?.className,context:text('#host-context'),contextHidden:q('#host-context')?.hidden,metric:q('#chart-legend .active')?.dataset.metric,metrics:text('#metrics'),vram:text('#metrics [data-metric=gpu_memory]'),gpuDetails:text('#gpu-cards'),search:q('#process-search')?.value,gpuOnly:q('#gpu-only')?.checked,rows:[...document.querySelectorAll('#process-rows [data-process]')].map(r=>({pid:Number(r.dataset.process),text:r.textContent.trim()})),count:Number(text('#process-count')),timeline:Number(q('#timeline')?.value),timelineMin:Number(q('#timeline')?.min),timelineMax:Number(q('#timeline')?.max),timelineText:q('#timeline')?.getAttribute('aria-valuetext'),summary:q('#selected-summary')?.hidden?'':text('#selected-summary'),summaryHidden:q('#selected-summary')?.hidden,busy:q('#view-monitor')?.getAttribute('aria-busy')==='true',error:q('#error-banner')?.hidden?'':text('#error-banner'),width:innerWidth,scrollWidth:document.documentElement.scrollWidth,clientWidth:document.documentElement.clientWidth,view:[...document.querySelectorAll('.view')].find(e=>!e.hidden)?.id,detail:q('#process-dialog')?.open?text('#process-dialog'):'',events:text('#events-list'),eventsBusy:q('#events-list')?.getAttribute('aria-busy')==='true'}; })()");
      return lastState;
    };
    const waitState = (predicate, label) => eventually(async () => {
      const value = await state();
      return predicate(value) ? value : null;
    }, label);
    const key = async (key, code, windowsVirtualKeyCode, modifiers = 0) => {
      await command('Input.dispatchKeyEvent', {type:'keyDown', key, code, windowsVirtualKeyCode, modifiers});
      await command('Input.dispatchKeyEvent', {type:'keyUp', key, code, windowsVirtualKeyCode, modifiers:0});
    };
    const tap = async (selector, horizontal = .5) => {
      const point = await evaluate("(async()=>{ const e=document.querySelector(" + JSON.stringify(selector) + "); if(!e)throw Error('Missing control: '+" + JSON.stringify(selector) + "); e.scrollIntoView({block:'center',inline:'nearest',behavior:'instant'}); await new Promise(requestAnimationFrame); const r=e.getBoundingClientRect(); if(!r.width||!r.height)throw Error('Hidden control: '+" + JSON.stringify(selector) + "); return{x:r.left+r.width*" + horizontal + ",y:r.top+r.height/2}; })()");
      if (mobile) {
        await command('Input.dispatchTouchEvent', {type:'touchStart', touchPoints:[{...point, radiusX:1, radiusY:1, force:1}]});
        await command('Input.dispatchTouchEvent', {type:'touchEnd', touchPoints:[]});
      } else {
        await command('Input.dispatchMouseEvent', {type:'mouseMoved', ...point});
        await command('Input.dispatchMouseEvent', {type:'mousePressed', ...point, button:'left', clickCount:1});
        await command('Input.dispatchMouseEvent', {type:'mouseReleased', ...point, button:'left', clickCount:1});
      }
    };
    const visibleProcessCell = async (column, value, resource) => {
      const cell = await evaluate("(() => { const e=document.querySelector('#process-rows [data-process=\"4102\"] td:nth-child(" + column + ")'), viewport=document.querySelector('.table-scroll'); if(!e||!viewport)return null; const r=e.getBoundingClientRect(), v=viewport.getBoundingClientRect(); return {text:e.textContent.trim(),width:r.width,height:r.height,left:r.left,right:r.right,viewportLeft:v.left+viewport.clientLeft,viewportRight:v.left+viewport.clientLeft+viewport.clientWidth,resource:e.closest('.process-panel')?.dataset.resource}; })()");
      assert.ok(cell, 'The selected resource cell exists for PID 4102');
      assert.equal(cell.text, value, 'The selected resource cell shows the recorded process value');
      assert.equal(cell.resource, resource, 'The narrow process table follows the selected resource');
      assert.ok(cell.width>0 && cell.height>0, 'The selected process resource is rendered on the narrow layout');
      assert.ok(cell.left>=cell.viewportLeft-.5 && cell.right<=cell.viewportRight+.5, 'The selected resource is readable without horizontally scrolling the process table');
      return cell;
    };
    const screenshot = async name => {
      if (!config.artifactDir) return null;
      await eventually(() => evaluate("document.querySelector('#toast')?.hidden!==false"), 'transient feedback clears before evidence capture', 5000);
      await fs.mkdir(config.artifactDir, {recursive:true});
      await evaluate("scrollTo({top:0,left:0,behavior:'instant'})");
      const {cssContentSize} = await command('Page.getLayoutMetrics');
      const result = await command('Page.captureScreenshot', {
        format:'png', fromSurface:true, captureBeyondViewport:true,
        clip:{x:0,y:0,width:cssContentSize.width,height:cssContentSize.height,scale:1}
      });
      const filename = path.join(config.artifactDir, width + '-' + name + '.png');
      await fs.writeFile(filename, Buffer.from(result.data, 'base64'));
      return filename;
    };
    const checkWidth = value => {
      assert.equal(value.width, width, 'The responsive viewport has the requested width');
      assert.equal(value.scrollWidth, value.clientWidth, 'The page must not overflow horizontally');
    };
    const selectHost = async hostId => {
      if (!mobile) return tap('#host-list [data-host=' + JSON.stringify(hostId) + ']');
      const index = await evaluate("[...document.querySelector('#mobile-host').options].findIndex(o=>o.value===" + JSON.stringify(hostId) + ")");
      assert.ok(index >= 0, 'Host is available in the mobile selector');
      await tap('#mobile-host');
      await key('Home', 'Home', 36);
      for (let i=0; i<index; i++) await key('ArrowDown', 'ArrowDown', 40);
      await key('Enter', 'Enter', 13);
    };

    await command('Page.navigate', {url:config.url});
    if(config.demo){
      const sample=await waitState(s=>s.hostId?.startsWith('demo:')&&s.rows.length>0,'demo sample');
      await tap('[data-view=events]');
      await waitState(s=>s.view==='view-events','demo events view');
      const data=await evaluate("fetch('/api/events').then(r=>r.json())");
      assert.ok(data.total>0,'The demo collector has recorded incidents');
      const scope=await evaluate("document.querySelector('#event-host').value");
      assert.equal(scope,sample.hostId,'The first event scope resolves to the canonical demo host');
      const visible=await waitState(s=>s.events.includes('VRAM pressure'),'first demo incident is visible');
      assert.doesNotMatch(visible.events,/No events/);
      assert.deepEqual(errors,[]);
      process.stdout.write(JSON.stringify({width,height,passed:true,demo:{host:sample.hostId,events:data.total,scope}})+'\n');
      return;
    }
    const initial = await waitState(s => s.rows.some(r=>r.pid===4102) && /online/.test(s.statusClass) && !s.busy, 'initial live data');
    checkWidth(initial);
    const localHost = initial.hostId;
    await tap('#process-search');
    await key('a', 'KeyA', 65, 2);
    await command('Input.insertText', {text:'ffmpeg'});
    await waitState(s => s.rows.length===1 && s.rows[0].pid===4120, 'ffmpeg search');
    await tap('#gpu-only');
    await waitState(s => s.gpuOnly && s.count===0, 'GPU filter excludes ffmpeg');
    await tap('[data-view=events]');
    await waitState(s => s.view==='view-events' && s.events.includes('98.4'), 'recorded events');
    const events = await evaluate("fetch('/api/events').then(r=>r.json()).then(d=>d.events)");
    const incident = events.find(e => e.rule==='gpu_memory' && e.status!=='active' && Math.abs((e.context?.timestamp??0)-config.peak)<.001);
    assert.ok(incident, 'The fixture has the recovered GPU-memory incident at the expected peak');
    const incidentText = await evaluate("document.querySelector('[data-inspect-event=\"" + incident.id + "\"]').closest('article').textContent");
    assert.match(incidentText, /98\.4/);
    assert.match(incidentText, /37\.5/);
    assert.match(incidentText, /95\.0/);
    await tap('[data-inspect-event="' + incident.id + '"]');
    const peak = await waitState(s => s.view==='view-monitor' && /historical/.test(s.statusClass) && !s.busy && s.metric==='gpu_memory' && Math.abs(s.timeline-config.peak)<.001, 'event peak replay');
    assert.equal(peak.search, '', 'Event inspection clears an unrelated process search');
    assert.equal(peak.gpuOnly, false, 'Event inspection clears an unrelated GPU filter');
    assert.ok(peak.rows.some(r=>r.pid===4102 && /25\.2\s*GiB/.test(r.text)), 'The peak snapshot displays python-trainer PID 4102 and its 25.2 GiB allocation');
    assert.equal(peak.timelineText, peak.context, 'The timeline accessible time matches the selected snapshot');
    assert.ok(peak.timeline > peak.timelineMin && peak.timeline < peak.timelineMax, 'The incident selects its position within history');
    assert.match(peak.vram, /GPU\s*0/);
    assert.match(peak.vram, /98\.4/);
    assert.match(peak.vram, /31\.5\s*GiB\s*\/\s*32\.0\s*GiB/);
    assert.match(peak.vram, /50\.8/);
    assert.match(peak.vram, /32\.5\s*GiB\s*\/\s*64\.0\s*GiB/);
    checkWidth(peak);
    const incidentURL = await evaluate('location.href');
    const savedLocation = new URL(incidentURL);
    assert.equal(Number(savedLocation.searchParams.get('at')),peak.timeline);
    assert.equal(savedLocation.searchParams.get('gpu_index'),'0');
    await command('Page.reload',{ignoreCache:true});
    const reloaded = await waitState(s => /historical/.test(s.statusClass) && !s.busy && s.timeline===peak.timeline && s.rows.some(r=>r.pid===4102), 'incident survives reload');
    assert.equal(reloaded.context,peak.context);
    assert.equal(reloaded.metric,peak.metric);
    assert.equal(reloaded.hostId,peak.hostId);
    const processCells = [];
    if (mobile) processCells.push(await visibleProcessCell(5, '25.2 GiB', 'gpu_memory'));
    const axisLabel = await evaluate("(() => { const e=[...document.querySelectorAll('#history-chart text')].find(e=>e.textContent==='100%'); const r=e?.getBoundingClientRect(); return r?{width:r.width,height:r.height}:null; })()");
    assert.ok(axisLabel && axisLabel.width>=15 && axisLabel.height>=10, 'Chart axis labels remain readable at the selected viewport width');
    const captures = [];
    captures.push(await screenshot('incident'));
    captures.push(await screenshot('gpu-capacity'));

    for (const metric of ['memory','cpu']) {
      await tap('#chart-legend [data-metric=' + JSON.stringify(metric) + ']');
      const selected = await waitState(s => s.metric===metric && !s.busy, 'same-time ' + metric + ' inspection');
      assert.equal(selected.context, peak.context, 'Changing resource preserves the exact investigation time');
      assert.equal(selected.timeline, peak.timeline, 'Changing resource preserves the timeline cursor');
      assert.equal(selected.timelineText, peak.context);
      assert.ok(selected.rows.some(r=>r.pid===4102), 'The selected snapshot retains the actual peak process');
      if (mobile && metric==='memory') processCells.push(await visibleProcessCell(4, '12.0 GiB', 'memory'));
    }
    await tap('#process-rows [data-pid="4102"]');
    const detail = await waitState(s => s.detail.includes('PID 4102'), 'historical process detail');
    assert.match(detail.detail, /25\.2\s*GiB/);
    await tap('#process-dialog .close-dialog');
    await tap('#timeline', .25);
    const scrubbed = await waitState(s => /historical/.test(s.statusClass) && !s.busy && s.context!==peak.context && s.timelineText===s.context, 'manual timeline selection');
    assert.ok(scrubbed.rows.length, 'Timeline selection supplies the selected snapshot processes');
    await tap('#history-chart', .75);
    const chartSelected = await waitState(s => /historical/.test(s.statusClass) && !s.busy && s.timeline!==scrubbed.timeline && s.timelineText===s.context, 'chart point selection at the responsive width');
    assert.ok(chartSelected.rows.length, 'Chart selection supplies the selected snapshot processes');
    await tap('#return-live');
    const returned = await waitState(s => /online/.test(s.statusClass) && !s.busy && s.summaryHidden && s.contextHidden, 'return to live');
    assert.equal(returned.summary, '');
    assert.doesNotMatch(returned.error, /404|Loading|載入中/i);
    checkWidth(returned);

    await tap('[data-view=events]');
    await waitState(s => s.view==='view-events', 'GPU temperature incident list');
    const thermal = events.find(e => e.rule==='gpu_temperature' && e.context?.index===1);
    assert.ok(thermal, 'The fixture includes a thermal incident on the other GPU');
    await tap('[data-inspect-event="' + thermal.id + '"]');
    const deviceIncident = await waitState(s => s.metric==='temperature' && !s.busy && /GPU 1/.test(s.summary), 'GPU-specific thermal replay');
    assert.match(deviceIncident.summary, /95\.0 °C/, 'The event uses GPU 1 temperature, not another card maximum');
    assert.match(deviceIncident.vram, /GPU 1/);
    assert.match(deviceIncident.vram, /1\.0 GiB \/ 32\.0 GiB/);
    assert.deepEqual(deviceIncident.rows.map(r=>r.pid), [4201], 'Only the affected GPU processes are selected');
    const deviceColumn = await evaluate("document.querySelector('.process-panel').dataset.resource");
    assert.equal(deviceColumn, 'gpu_memory', 'Thermal investigations show GPU process memory on phones');
    const tempAxis = await evaluate("[...document.querySelectorAll('#history-chart text')].map(e=>e.textContent)");
    assert.ok(tempAxis.every(label=>label.endsWith('°C')), 'Temperature has its own units');
    await tap('#chart-legend [data-metric=cpu]');
    const sameTimeCpu = await waitState(s => s.metric==='cpu' && !s.busy && s.rows.length>1, 'same-time CPU attribution');
    assert.equal(sameTimeCpu.timeline, deviceIncident.timeline);
    await tap('#chart-legend [data-metric=gpu]');
    const sameDevice = await waitState(s => s.metric==='gpu' && !s.busy && s.rows.length===1, 'same GPU after metric change');
    assert.equal(sameDevice.rows[0].pid,4201);
    await tap('#device-filter');
    await waitState(s => !s.busy && s.rows.length>1, 'clear device filter');
    await tap('#return-live');
    await waitState(s => /online/.test(s.statusClass) && !s.busy && s.summaryHidden, 'return from device incident');

    let oldHistory = null;
    if (config.oldPeak) {
      await tap('[data-view=events]');
      await waitState(s => s.view==='view-events', 'older incident list');
      const older = events.find(e => e.rule==='gpu_memory' && Math.abs((e.context?.timestamp??0)-config.oldPeak)<.001);
      assert.ok(older, 'The fixture includes an incident older than the initial chart');
      await tap('[data-inspect-event="' + older.id + '"]');
      oldHistory = await waitState(s => /historical/.test(s.statusClass) && !s.busy && Math.abs(s.timeline-config.oldPeak)<.001, 'older incident auto-range');
      assert.ok(oldHistory.timeline>=oldHistory.timelineMin && oldHistory.timeline<=oldHistory.timelineMax, 'History expands to include the older incident');
      assert.equal(oldHistory.timelineText, oldHistory.context);
      const cursor = await evaluate("(() => { const svg=document.querySelector('#history-chart svg'), line=svg?.querySelector('line[stroke-dasharray]'); return line ? {x:Number(line.getAttribute('x1')),width:svg.viewBox.baseVal.width} : null; })()");
      assert.ok(cursor!==null && cursor.x>=32 && cursor.x<=cursor.width-12, 'The older incident cursor is visible in the responsive chart');
      await tap('#chart-legend [data-metric="memory"]');
      const oldMemory = await waitState(s => s.metric==='memory' && !s.busy, 'older incident RAM at the same time');
      assert.equal(oldMemory.timeline, oldHistory.timeline);
      assert.equal(oldMemory.context, oldHistory.context);
      await tap('#return-live');
      await waitState(s => /online/.test(s.statusClass) && !s.busy && s.summaryHidden, 'return from older incident');
    }

    await selectHost('lab-node');
    const remote = await waitState(s => s.hostId==='lab-node' && /offline/.test(s.statusClass) && !s.busy, 'offline host selection');
    assert.equal(remote.count, 0, 'Offline live view has no stale process rows');
    await tap('[data-view=events]');
    const eventScope=await waitState(s => s.view==='view-events' && !s.eventsBusy && s.events.includes('lab-node'), 'offline incident list');
    assert.match(eventScope.events,/lab-node/);
    assert.doesNotMatch(eventScope.events,/ai-workstation|empty-node/, 'A host switch scopes the event list');
    const offline = events.find(e => e.rule==='host_offline' && e.host_id==='lab-node');
    assert.ok(offline, 'The fixture records the offline incident');
    await tap('#event-host');await key('Home','Home',36);await key('Enter','Enter',13);
    await waitState(s=>s.events.includes('ai-workstation')&&s.events.includes('lab-node'),'all-host incident list before inspection');
    const eventListURL=await evaluate('location.href');
    const delayResponse = await fetch(new URL('/__fixture__/delay', config.url), {
      method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({seconds:.5})
    });
    assert.equal(delayResponse.status, 200, 'The fixture can delay a snapshot response');
    await tap('[data-inspect-event="' + offline.id + '"]');
    await waitState(s => s.hostId==='lab-node' && s.busy, 'offline inspection pending');
    await tap('#chart-legend [data-metric="memory"]');
    const offlineHistory = await waitState(s => s.hostId==='lab-node' && /historical/.test(s.statusClass) && s.metric==='memory' && !s.busy, 'RAM selected while offline history is loading');
    assert.doesNotMatch(offlineHistory.error, /No history was recorded|404|Loading/i, 'Changing resource during offline inspection preserves the nearest recorded snapshot');
    await fetch(new URL('/__fixture__/delay', config.url), {
      method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({seconds:0})
    });
    assert.equal(offlineHistory.timeline, Number(config.offlineAt), 'Offline inspection uses the last recorded snapshot');
    assert.ok(offlineHistory.rows.length, 'Offline history still supplies recorded process attribution');
    checkWidth(offlineHistory);
    await evaluate('history.back()');
    await waitState(s=>s.view==='view-events','browser back to incident list');
    assert.equal(await evaluate('location.href'),eventListURL,'Browser Back preserves the original event scope');
    assert.equal(await evaluate("document.querySelector('#event-host').value"),'');
    await waitState(s=>s.events.includes('ai-workstation')&&s.events.includes('lab-node'),'all-host event list restored');
    await tap('[data-inspect-event="' + offline.id + '"]');
    await waitState(s=>s.hostId==='lab-node'&&/historical/.test(s.statusClass)&&!s.busy,'offline inspection from restored list');
    await tap('#return-live');
    const offlineLive = await waitState(s => /offline/.test(s.statusClass) && !s.busy && s.contextHidden && s.summaryHidden, 'offline return to live');
    assert.equal(offlineLive.count, 0);
    assert.equal(offlineLive.rows.length, 0);
    assert.doesNotMatch(offlineLive.metrics, /\d+(?:\.\d+)?\s*%/, 'Offline live metrics do not display historical percentages');
    assert.doesNotMatch(offlineLive.error, /404|Loading|載入中/i);
    assert.equal(offlineLive.summary, '');
    checkWidth(offlineLive);
    captures.push(await screenshot('offline-live'));

    const reconnect = await fetch(new URL('/__fixture__/remote', config.url), {
      method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({online:true})
    });
    assert.equal(reconnect.status, 200, 'The test fixture accepts the simulated reconnection');
    await tap('#refresh');
    const restored = await waitState(s => s.hostId==='lab-node' && /online/.test(s.statusClass) && !s.busy && s.rows.length>0, 'simulated host reconnect');
    assert.equal(restored.error, '', 'Reconnection clears the offline error');
    assert.equal(restored.summary, '');
    checkWidth(restored);

    await tap('[data-view=events]');
    await waitState(s => s.view==='view-events', 'missing-history incident list');
    await tap('#event-host');
    await key('Home', 'Home', 36);
    await key('Enter', 'Enter', 13);
    await waitState(s => s.events.includes('empty-node') && s.events.includes('ai-workstation'), 'all-host event scope');
    const emptyEvent = events.find(e => e.rule==='host_offline' && e.host_id==='empty-node');
    assert.ok(emptyEvent, 'The fixture includes an offline host without any stored snapshots');
    await tap('[data-inspect-event="' + emptyEvent.id + '"]');
    const emptyHistory = await waitState(s => s.hostId==='empty-node' && !s.busy && s.error.includes('No history was recorded at this event time.'), 'missing-history feedback');
    assert.equal(emptyHistory.count, 0);
    assert.equal(emptyHistory.summary, '');
    assert.doesNotMatch(emptyHistory.error, /404|Loading|載入中/i);
    checkWidth(emptyHistory);
    if (mobile) {
      const emptyTable = await evaluate("(() => { const e=document.querySelector('.table-scroll'); return {width:e.clientWidth,scroll:e.scrollWidth}; })()");
      assert.equal(emptyTable.scroll, emptyTable.width, 'The empty process table also fits the narrow layout');
    }

    await selectHost(localHost);
    await waitState(s => s.hostId===localHost && /online/.test(s.statusClass) && !s.busy, 'return to original host');
    await tap('[data-view=events]');
    await waitState(s => s.view==='view-events', 'event investigation tools');
    await tap('#event-search');
    await command('Input.insertText',{text:'4201'});
    await waitState(s => s.events.includes('PID 4201') && !s.events.includes('PID 4102'), 'search event by culprit PID');
    const filterURL = await evaluate('location.href');
    assert.equal(new URL(filterURL).searchParams.get('q'),'4201');
    await command('Page.reload',{ignoreCache:true});
    await waitState(s => s.view==='view-events' && s.events.includes('PID 4201') && !s.events.includes('PID 4102'), 'event search survives reload');
    await evaluate("(() => {const d=new Date();d.setDate(d.getDate()+2);const value=[d.getFullYear(),String(d.getMonth()+1).padStart(2,'0'),String(d.getDate()).padStart(2,'0')].join('-');const input=document.querySelector('#event-since');input.value=value;input.dispatchEvent(new Event('change',{bubbles:true}));})()");
    await waitState(s => s.events==='No events', 'event date excludes older recovered incidents');
    await evaluate("(() => {const input=document.querySelector('#event-since');input.value='';input.dispatchEvent(new Event('change',{bubbles:true}));})()");
    await waitState(s => s.events.includes('PID 4201'), 'clearing event date restores matching incident');
    await tap('#events-list [data-select-event]');
    await eventually(()=>evaluate("!document.querySelector('#ack-events').disabled"),'event selection enables acknowledgement');
    await tap('#ack-events');
    await eventually(()=>evaluate("document.querySelectorAll('#events-list [data-ack]').length===0"),'selected event acknowledged');
    const acknowledged = await evaluate("fetch('/api/events?q=4201').then(r=>r.json()).then(d=>d.events)");
    assert.ok(acknowledged.length>0 && acknowledged.every(e=>e.acknowledged),'Batch acknowledgement persists');
    await tap('#event-search');
    await key('a','KeyA',65,2);await key('Backspace','Backspace',8);
    await waitState(s => s.events.includes('PID 4102'), 'clear event search');
    await tap('#select-events');await tap('#ack-events');
    await eventually(()=>evaluate("document.querySelectorAll('#events-list [data-ack]').length===0"),'all visible unread events acknowledged');
    const counts = await evaluate("fetch('/api/events').then(r=>r.json())");
    assert.ok(counts.events.filter(e=>e.host_id==='local').every(e=>e.acknowledged));
    assert.ok(counts.events.some(e=>e.host_id==='empty-node'&&!e.acknowledged),'Other host events stay unread');
    assert.equal(counts.active_unread,counts.events.filter(e=>e.status==='active'&&!e.acknowledged).length);
    checkWidth(await state());
    captures.push(await screenshot('events'));

    await tap('[data-view=settings]');
    await waitState(s => s.view==='view-settings', 'settings navigation');
    await tap('#settings-form button[type=submit]');
    await eventually(()=>evaluate("document.querySelector('#settings-result').textContent==='Saved'"),'settings save feedback');
    await tap('#settings-form input[name=interval]');
    await key('a','KeyA',65,2);
    await command('Input.insertText',{text:'2'});
    await eventually(()=>evaluate("document.querySelector('#settings-result').textContent==='Unsaved changes'"),'unsaved settings feedback');
    await tap('#settings-form button[type=submit]');
    await eventually(()=>evaluate("document.querySelector('#settings-result').textContent==='Saved'"),'changed settings saved');
    const updatedSettings = await evaluate("fetch('/api/settings').then(r=>r.json())");
    assert.equal(updatedSettings.interval,2);
    assert.equal(updatedSettings.alert_duration,0);
    assert.equal(updatedSettings.thresholds.cpu,null,'Changing interval preserves disabled alert rules');
    assert.equal(await evaluate("document.querySelector('#notification-result').textContent"),'Off');
    assert.equal(await evaluate("document.querySelector('#notification-test').disabled"),true);
    const notificationURL=new URL('/__fixture__/notify',config.url).href;
    await tap('[name=notification_webhook_url]');await command('Input.insertText',{text:notificationURL});
    const formats=['json','slack','discord'];
    for(let index=0;index<formats.length;index++){
      await tap('[name=notification_webhook_format]');await key('Home','Home',36);
      for(let step=0;step<index;step++)await key('ArrowDown','ArrowDown',40);
      await key('Enter','Enter',13);
      await tap('#notification-test');
      await eventually(()=>evaluate("document.querySelector('#notification-result').textContent.startsWith('Delivered')&&!document.querySelector('#notification-test').disabled"),'notification test delivered');
      const received=await evaluate("fetch('/__fixture__/notifications').then(r=>r.json()).then(d=>d.messages)");
      assert.equal(received.length,index+1,'One explicit test produces one notification');
      const payload=received.at(-1);
      if(formats[index]==='slack')assert.match(payload.text,/Vital/i);
      else if(formats[index]==='discord'){
        assert.match(payload.content,/Vital/i);
        assert.deepEqual(payload.allowed_mentions,{parse:[]});
      }else assert.match(JSON.stringify(payload),/test/i);
      const saved=await evaluate("fetch('/api/settings').then(r=>r.json())");
      assert.equal(saved.notification_webhook_url,notificationURL);
      assert.equal(saved.notification_webhook_format,formats[index]);
    }
    checkWidth(await state());captures.push(await screenshot('notifications'));
    await command('Page.reload',{ignoreCache:true});
    await waitState(s=>s.view==='view-settings','notification settings reload');
    await eventually(()=>evaluate("document.querySelector('[name=notification_webhook_url]').value==="+JSON.stringify(notificationURL)),'webhook persists');
    assert.equal(await evaluate("document.querySelector('[name=notification_webhook_url]').type"),'password');
    await tap('[name=language]');await key('Home','Home',36);await key('Enter','Enter',13);
    await tap('#settings-form button[type=submit]');
    await eventually(()=>evaluate("document.querySelector('#settings-result').textContent==='已儲存'"),'notification settings in Traditional Chinese');
    assert.equal(await evaluate("document.querySelector('#notification-test').textContent"),'儲存並測試');
    checkWidth(await state());captures.push(await screenshot('notifications-zh'));
    await tap('[name=language]');await key('End','End',35);await key('Enter','Enter',13);
    await tap('[name=notification_webhook_url]');await key('a','KeyA',65,2);
    await command('Input.insertText',{text:new URL('/__fixture__/notify-fail',config.url).href});
    await tap('#notification-test');
    await eventually(()=>evaluate("document.querySelector('#notification-result').textContent.startsWith('Delivery failed')&&!document.querySelector('#notification-test').disabled"),'notification failure feedback');
    assert.equal(expectedNotificationFailures.length,1);
    assert.match(await evaluate("document.querySelector('#notification-result').textContent"),/503/);
    await tap('[name=notification_webhook_url]');await key('a','KeyA',65,2);await key('Backspace','Backspace',8);
    await tap('#settings-form button[type=submit]');
    await eventually(()=>evaluate("document.querySelector('#notification-result').textContent==='Off'&&document.querySelector('#settings-result').textContent==='Saved'"),'blank webhook disables delivery');
    assert.equal(await evaluate("document.querySelector('#notification-test').disabled"),true);
    const notificationEvidence={formats,delivered:3,failureFeedback:true,disabled:true};
    await tap('#settings-add-host');
    const setup = await evaluate("({guide:document.querySelector('.host-setup').textContent,advanced:document.querySelector('#host-advanced').open,command:document.querySelector('#host-form [name=command]').value})");
    assert.match(setup.guide,/SSH/);
    assert.match(setup.guide,/Remote installation/);
    assert.equal(setup.advanced,false);
    assert.equal(setup.command,'vital --agent --interval 2');
    await tap('#host-dialog .close-dialog');
    await tap('[data-view=monitor]');
    await waitState(s => s.view==='view-monitor' && /online/.test(s.statusClass), 'return after settings');

    assert.deepEqual(errors, [], 'The workflow must not raise browser exceptions');
    assert.deepEqual(failedRequests, [], 'The workflow must not produce HTTP errors');
    const result = {
      width,height,input:mobile?'touch':'mouse',passed:true,notifications:notificationEvidence,
      incident:{id:incident.id,time:peak.context,timeline:peak.timeline,process:peak.rows.find(r=>r.pid===4102),vram:peak.vram,events:incidentText.trim()},
      offline:{historyTime:offlineHistory.context,lastSnapshot:offlineHistory.timeline,pendingMetricSwitch:offlineHistory.metric,liveStatus:offlineLive.status,liveProcesses:offlineLive.count,loading:offlineLive.busy,error:offlineLive.error},
      reconnect:{status:restored.status,processes:restored.count,error:restored.error},
      olderIncident:oldHistory?{time:oldHistory.context,timeline:oldHistory.timeline,range:[oldHistory.timelineMin,oldHistory.timelineMax]}:null,
      missingHistory:{status:emptyHistory.status,message:emptyHistory.error,loading:emptyHistory.busy},
      layout:{viewport:peak.width,scrollWidth:peak.scrollWidth,axisLabel,processCells},
      captures:captures.filter(Boolean),errors,failedRequests,expectedMissingHistory
    };
    await protocol.call('Browser.close').catch(()=>{});
    await Promise.race([exit, delay(3000)]);
    process.stdout.write(JSON.stringify(result) + '\n');
  } catch (error) {
    if (lastState) process.stderr.write(JSON.stringify({lastState}) + '\n');
    throw error;
  } finally {
    if (protocol && !exited) await protocol.call('Browser.close').catch(()=>{});
    if (chrome && !exited) {
      if (process.platform==='win32') {
        await new Promise(resolve => {
          const stop = spawn('taskkill', ['/PID',String(chrome.pid),'/T','/F'], {stdio:'ignore',windowsHide:true});
          stop.on('error', resolve);
          stop.on('exit', resolve);
        });
      } else chrome.kill('SIGTERM');
      await eventually(async()=>exited, 'closing the test browser', 3000).catch(()=>{});
    }
    await fs.rm(profile, {recursive:true,force:true,maxRetries:5,retryDelay:100});
  }
})().catch(error => {
  process.stderr.write((error.stack || String(error)) + '\n');
  process.exitCode=1;
});
