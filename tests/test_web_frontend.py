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
const {SnapshotSelection,eventInspection,readSettingsValues,settingsPatch}=require('./sysmon/web_assets/app.js');
function deferred(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b});return{promise,resolve,reject};}
(async()=>{
'''
        result = subprocess.run([shutil.which("node"), "-e", setup + script + "\n})().catch(error=>{console.error(error);process.exitCode=1});"],
                                cwd=root, capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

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


if __name__ == "__main__":
    unittest.main()
