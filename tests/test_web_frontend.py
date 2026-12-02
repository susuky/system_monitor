"""Replay the observed history-selection races against the shipped JavaScript."""
from pathlib import Path
import shutil
import subprocess
import unittest


@unittest.skipUnless(shutil.which("node"), "Node is required for browser-state regression tests")
class BrowserStateTests(unittest.TestCase):
    def run_script(self, script):
        root = Path(__file__).resolve().parents[1]
        setup = '''
const assert=require('node:assert/strict');
const {SnapshotSelection,eventInspection,selectionTarget,historyIndex,processResource,gpuSummary,readSettingsValues,settingsPatch,historySegments,resetEventFilters,metricProcessSort,readLocation}=require('./sysmon/web_assets/app.js');
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b});return{promise,resolve,reject};}
(async()=>{
'''
        result = subprocess.run([shutil.which("node"), "-e", setup + script + "\n})().catch(error=>{console.error(error);process.exitCode=1});"],
                                cwd=root, capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_gpu_memory_summary_uses_same_device_and_preserves_missing_readings(self):
        self.run_script('''
const gpus=[
{index:0,memory_used:23.8,memory_total:24},
{index:1,memory_used:1,memory_total:48},
{index:2,memory_used:null,memory_total:8},
{index:3,memory_shared:true,memory_used:99,memory_total:100}
];
const peak=gpuSummary(gpus).highest;
assert.equal(peak.index,0);
assert.equal(peak.used,23.8);assert.equal(peak.total,24);
assert.ok(Math.abs(peak.percent-99.1666667)<0.0001);
assert.equal(gpuSummary([{index:0,memory_used:null,memory_total:24}]).highest,null);
assert.equal(gpuSummary([{index:0,memory_used:0,memory_total:24}]).highest.percent,0);
''')

    def test_sparse_history_retains_isolated_points_and_uses_peak_timestamps(self):
        self.run_script('''
const rows=[
{timestamp:110,cpu_max:40,cpu_max_at:100},
{timestamp:120,cpu_max:70,cpu_max_at:115},
{timestamp:180,cpu_max:90,cpu_max_at:175},
{timestamp:185,cpu_max:null,cpu:null},
{timestamp:190,cpu_max:3,cpu_max_at:190}];
assert.deepEqual(historySegments(rows,'cpu',20),[
[{stamp:100,value:40},{stamp:115,value:70}],
[{stamp:175,value:90}],[{stamp:190,value:3}]]);
assert.equal(historyIndex(rows,175,'cpu'),2);
assert.equal(historyIndex(rows,115,'cpu'),1);
assert.equal(historyIndex([],175,'cpu'),-1);
''')

    def test_event_replay_removes_prior_process_filters(self):
        self.run_script('''
const search={value:'database'},gpuOnly={checked:true};
resetEventFilters(search,gpuOnly);
assert.equal(search.value,'');assert.equal(gpuOnly.checked,false);
''')

    def test_incident_link_restores_host_metric_time_range_and_device(self):
        self.run_script('''
assert.deepEqual(readLocation('?host=lab-node&metric=temperature&seconds=900&at=1700000100&until=1700000550&gpu_index=1'),
 {host:'lab-node',view:'monitor',metric:'temperature',seconds:900,at:1700000100,until:1700000550,gpuIndex:1});
assert.equal(readLocation('?view=events').view,'events');
assert.equal(readLocation('?host=demo%3Aworkstation').host,'demo:workstation');
const invalid=readLocation('?metric=bad&at=NaN&seconds=-1&gpu_index=-2&view=missing');
assert.equal(invalid.metric,'cpu');assert.equal(invalid.at,null);assert.equal(invalid.seconds,3600);
assert.equal(invalid.gpuIndex,null);assert.equal(invalid.view,'monitor');
''')

    def test_gpu_event_preserves_device_and_selects_gpu_processes(self):
        self.run_script('''
const event=eventInspection({host_id:'lab',rule:'gpu_temperature',started_at:100,context:{index:1,timestamp:120}});
assert.deepEqual(event,{host:'lab',at:120,metric:'temperature',gpuIndex:1});
for(const metric of ['gpu','gpu_memory','temperature'])assert.equal(metricProcessSort(metric),'gpu_memory');
assert.equal(metricProcessSort('memory'),'memory');assert.equal(metricProcessSort('cpu'),'cpu');
const cards=gpuSummary([{index:0,utilization:100,memory_used:31,memory_total:32,temperature:60},
 {index:1,utilization:20,memory_used:8,memory_total:24,temperature:95}],event.gpuIndex);
assert.equal(cards.focused.index,1);assert.equal(cards.focused.temperature,95);
assert.equal(cards.focusedMemory.used,8);assert.equal(cards.focusedMemory.total,24);
assert.equal(cards.highest.index,0);
''')

    def test_settings_form_preserves_another_entry_points_changes(self):
        self.run_script('''
const form={elements:[
{name:'interval',type:'number',value:'1'},
{name:'history_enabled',type:'checkbox',checked:true},
{name:'threshold_cpu',type:'number',value:'95'},
{name:'threshold_memory',type:'number',value:'90'}
]};
const baseline=readSettingsValues(form);
const savedElsewhere={interval:1,history_enabled:false,thresholds:{cpu:88,memory:90}};
form.elements[0].value='2';form.elements[3].value='89';
const patch=settingsPatch(readSettingsValues(form),baseline);
assert.deepEqual(patch,{interval:2,thresholds:{memory:89}});
const saved={...savedElsewhere,...patch,thresholds:{...savedElsewhere.thresholds,...patch.thresholds}};
assert.equal(saved.history_enabled,false);assert.equal(saved.thresholds.cpu,88);
assert.equal(saved.interval,2);assert.equal(saved.thresholds.memory,89);
assert.deepEqual(settingsPatch(baseline,baseline),{});
form.elements[2].value='';
assert.equal(settingsPatch(readSettingsValues(form),baseline).thresholds.cpu,null);
''')

    def test_snapshot_and_processes_commit_together_and_latest_selection_wins(self):
        self.run_script('''
const commits=[],pending=[];
const selection=new SnapshotSelection({onPending:(value,request)=>pending.push([value,request?.at]),onCommit:(data,request)=>commits.push({data,request})});
const a=deferred(),b=deferred(),c=deferred(),d=deferred();
const older=selection.load({at:100},{snapshot:()=>a.promise,processes:()=>b.promise});
a.resolve({timestamp:100});await Promise.resolve();
assert.equal(commits.length,0,'new metrics must not appear above old process rows');
const newer=selection.load({at:200},{snapshot:()=>c.promise,processes:()=>d.promise});
d.resolve({rows:[{pid:200}]});await Promise.resolve();
assert.equal(commits.length,0,'new process rows must not appear under old metrics');
c.resolve({timestamp:200});assert.equal(await newer,true);
assert.equal(commits.length,1);assert.equal(commits[0].data.snapshot.timestamp,200);
assert.equal(commits[0].data.processes.rows[0].pid,200);
b.resolve({rows:[{pid:100}]});assert.equal(await older,false);
assert.equal(commits.length,1,'slow previous selection must not overwrite the new view');
assert.deepEqual(pending,[[true,100],[true,200],[false,200]]);
''')

    def test_return_to_live_discards_pending_history_result(self):
        self.run_script('''
const commits=[],pending=[],source=deferred();
const selection=new SnapshotSelection({onPending:value=>pending.push(value),onCommit:data=>commits.push(data)});
const load=selection.load({at:100},{snapshot:()=>source.promise,processes:()=>Promise.resolve({rows:[]})});
selection.cancel();source.resolve({timestamp:100});assert.equal(await load,false);
assert.deepEqual(commits,[]);assert.deepEqual(pending,[true,false]);
''')

    def test_superseded_error_cannot_clear_new_selection_loading(self):
        self.run_script('''
const pending=[],old=deferred(),current=deferred();
const selection=new SnapshotSelection({onPending:(value,request)=>pending.push([value,request?.at]),onCommit:()=>{}});
const first=selection.load({at:100},{snapshot:()=>old.promise,processes:()=>Promise.resolve({rows:[]})});
const second=selection.load({at:200},{snapshot:()=>current.promise,processes:()=>Promise.resolve({rows:[]})});
old.reject(Error('expired snapshot'));assert.equal(await first,false);
assert.deepEqual(pending,[[true,100],[true,200]]);
current.resolve({timestamp:200});await second;
assert.deepEqual(pending,[[true,100],[true,200],[false,200]]);
''')

    def test_event_without_exact_history_cannot_display_older_floor_sample(self):
        self.run_script('''
const commits=[],pending=[];
const selection=new SnapshotSelection({onPending:value=>pending.push(value),onCommit:data=>commits.push(data)});
await assert.rejects(selection.load({at:200,exact:true},{snapshot:()=>Promise.resolve({snapshot:{timestamp:100}}),processes:()=>Promise.resolve({rows:[{pid:100}]})}),error=>error.code==='NO_EVENT_SAMPLE');
assert.deepEqual(commits,[]);assert.deepEqual(pending,[true,false]);
await selection.load({at:200,exact:true},{snapshot:()=>Promise.resolve({snapshot:{timestamp:200}}),processes:()=>Promise.resolve({rows:[{pid:200}]})});
assert.equal(commits.length,1);assert.equal(commits[0].processes.rows[0].pid,200);
''')

    def test_event_replay_uses_its_own_metric_and_peak_time(self):
        self.run_script('''
assert.deepEqual(eventInspection({host_id:'ll1',rule:'disk',started_at:100,updated_at:999,context:{timestamp:145}}),{host:'ll1',metric:'disk',at:145});
assert.deepEqual(eventInspection({host_id:'windows',rule:'gpu_temperature',started_at:100,updated_at:999,context:{}}),{host:'windows',metric:'temperature',at:100});
assert.equal(eventInspection({host_id:'ll1',rule:'gpu_idle',started_at:100,context:{}}).metric,'gpu');
''')


    def test_phone_process_columns_follow_the_resource_being_investigated(self):
        self.run_script('''
assert.equal(processResource('gpu_memory','cpu'),'gpu_memory');
assert.equal(processResource('memory','gpu_memory'),'memory');
assert.equal(processResource('cpu','gpu_memory'),'cpu');
assert.equal(processResource('name','gpu_memory'),'gpu_memory');
assert.equal(processResource('pid','memory'),'memory');
assert.equal(processResource('name','gpu'),'gpu_memory');
assert.equal(processResource('pid','cpu'),'cpu');
''')

    def test_gpu_card_keeps_device_peak_and_total_denominators_separate(self):
        self.run_script('''
const GiB=1024**3;
const summary=gpuSummary([
 {index:0,utilization:30,temperature:60,memory_used:31.5*GiB,memory_total:32*GiB},
 {index:1,utilization:90,temperature:70,memory_used:1*GiB,memory_total:32*GiB}
]);
assert.equal(summary.busiest.index,1);
assert.deepEqual(summary.highest,{index:0,used:31.5*GiB,total:32*GiB,percent:98.4375});
assert.deepEqual(summary.total,{used:32.5*GiB,total:64*GiB,percent:50.78125});
const mixed=gpuSummary([{index:2,memory_used:15,memory_total:16},{index:9,memory_used:40,memory_total:80}]);
assert.equal(mixed.highest.index,2);
assert.equal(mixed.highest.percent,93.75);
assert.equal(mixed.total.percent,100*55/96);
''')

    def test_gpu_unknown_memory_is_not_zero_and_shared_ram_is_excluded(self):
        self.run_script('''
const known={index:0,memory_used:0,memory_total:32};
const missing={index:1,memory_used:null,memory_total:32};
const shared={index:2,memory_shared:true,memory_used:100,memory_total:100};
const summary=gpuSummary([known,missing,shared]);
assert.equal(summary.highest.index,0);
assert.equal(summary.highest.percent,0);
assert.equal(summary.complete,false);
assert.deepEqual(summary.total,{used:null,total:64,percent:null});
assert.equal(gpuSummary([missing]).highest,null);
assert.deepEqual(gpuSummary([known,shared]).total,{used:0,total:32,percent:0});
assert.equal(gpuSummary([shared]).dedicated,0);
assert.equal(gpuSummary([{index:0,memory_used:10,memory_total:null}]).highest,null);
''')

    def test_timeline_selection_uses_metric_peak_timestamps_with_gaps(self):
        self.run_script('''
const rows=[
 {timestamp:120,cpu_max_at:110,memory_max_at:120},
 {timestamp:300,cpu_max_at:250,memory_max_at:290},
 {timestamp:420,cpu_max_at:400,memory_max_at:410}
];
assert.equal(historyIndex(rows,399,'cpu'),2);
assert.equal(historyIndex(rows,280,'memory'),1);
assert.equal(historyIndex(rows,105,'cpu'),0);
assert.equal(historyIndex(rows,900,'cpu'),2);
assert.equal(historyIndex([] ,100,'cpu'),-1);
const inspected=eventInspection({host_id:'workstation',rule:'gpu_memory',context:{timestamp:400},started_at:390});
assert.equal(inspected.at,400);
assert.equal(historyIndex(rows,inspected.at,'memory'),2);
''')

    def test_single_history_bucket_draws_the_peak_not_the_average(self):
        self.run_script('''
const source=require('node:fs').readFileSync('./sysmon/web_assets/app.js','utf8');
const begin=source.indexOf('function renderHistory() {');
const end=source.indexOf('async function loadHistory()',begin);
const elements=new Map();
const element=selector=>{
  if(!elements.has(selector))elements.set(selector,{innerHTML:'',textContent:'',clientWidth:360,setAttribute(){}});
  return elements.get(selector);
};
const state={metric:'gpu_memory',seconds:604800,range:{since:0,until:160},at:120,pendingSelection:null,
  settings:{history_interval:5},series:[{timestamp:130,sample_count:10,gpu_memory:50,gpu_memory_max:98.4375,gpu_memory_max_at:120}]};
const render=new Function('state','$','$$','names','colors','finite','getComputedStyle','time','t','query',
  source.slice(begin,end)+';return renderHistory();');
render(state,element,()=>[],{gpu_memory:'VRAM'},{gpu_memory:'#f1c574'},Number.isFinite,
  ()=>({paddingLeft:'12px',paddingRight:'12px'}),String,key=>key,()=> '');
const svg=element('#history-chart').innerHTML;
const marker=svg.match(/<circle cx="([^"]+)" cy="([^"]+)"/);
assert.ok(marker,'A single bucket needs a visible peak marker');
assert.equal(Number(marker[1]),state.chartLeft);
const grid=[...svg.matchAll(/class="gridline"[^>]*y1="([^"]+)"/g)].map(m=>Number(m[1]));
const level=(Math.max(...grid)-Number(marker[2]))/(Math.max(...grid)-Math.min(...grid));
assert.ok(Math.abs(level-.984375)<1e-8,'The visible marker is 98.4375%, not the 50% average');
assert.ok(svg.includes('viewBox="0 0 336 210"'),'Chart coordinates follow the narrow content width');
assert.equal(element('#timeline').value,120);
''')

    def test_offline_live_commit_clears_a_pending_historical_selection(self):
        self.run_script('''
const old=deferred(),commits=[],pending=[];
const selection=new SnapshotSelection({onPending:value=>pending.push(value),onCommit:(data,request)=>commits.push({data,request})});
const history=selection.load({at:100,exact:true},{snapshot:()=>old.promise,processes:()=>Promise.resolve({rows:[{pid:100}]})});
const live=selection.load({at:null,live:true},{snapshot:()=>Promise.resolve({snapshot:null,hosts:[{id:'lab',status:'offline'}]}),processes:()=>Promise.resolve({rows:[],total:0,timestamp:null})});
assert.equal(await live,true);
old.resolve({snapshot:{timestamp:100}});assert.equal(await history,false);
assert.equal(commits.length,1);
assert.equal(commits[0].request.live,true);
assert.equal(commits[0].data.snapshot.snapshot,null);
assert.deepEqual(commits[0].data.processes.rows,[]);
assert.deepEqual(pending,[true,true,false]);
''')

    def test_metric_and_range_actions_follow_the_pending_investigation(self):
        self.run_script('''
assert.deepEqual(selectionTarget({at:10000,pendingSelection:{at:20000,exact:true}}),{at:20000,exact:true});
assert.deepEqual(selectionTarget({at:10000,pendingSelection:{at:205,exact:false}}),{at:205,exact:false});
assert.deepEqual(selectionTarget({at:190,pendingSelection:null}),{at:190,exact:true});
assert.deepEqual(selectionTarget({at:10000,pendingSelection:{at:null,live:true}}),{at:null,exact:true});
const pending=selectionTarget({at:10000,pendingSelection:{at:20000,exact:true}});
const until=Math.min(30000,pending.at+900/2);
assert.equal(until,20450,'15m must include the in-flight selection, not the previously rendered snapshot');
''')

    def test_offline_event_inspects_latest_sample_before_disconnect(self):
        self.run_script('''
const target=eventInspection({host_id:'lab',rule:'host_offline',started_at:205,context:{error:'timeout'}});
assert.deepEqual(target,{host:'lab',metric:'cpu',at:205});
const commits=[];
const selection=new SnapshotSelection({onPending:()=>{},onCommit:(data,request)=>commits.push({data,request})});
await selection.load({...target,exact:false},{snapshot:()=>Promise.resolve({snapshot:{timestamp:190}}),processes:()=>Promise.resolve({timestamp:190,rows:[{pid:100}]})});
assert.equal(commits[0].data.snapshot.snapshot.timestamp,190);
assert.equal(commits[0].data.processes.timestamp,190);
''')


if __name__ == "__main__":
    unittest.main()
