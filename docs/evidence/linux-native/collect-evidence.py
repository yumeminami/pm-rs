from pathlib import Path
from datetime import datetime,timezone
import hashlib,json,re,shutil,tarfile
work=Path('/tmp/pm-rs-linux-226483e');repo=Path('/Users/a32107/polymarket/pm-rs');dest=repo/'docs/evidence/linux-native'
archive=work/'reports-final.tar.gz';archive_hash=hashlib.sha256(archive.read_bytes()).hexdigest()
assert archive_hash=='ff82a8e43861ccbae9b613ce845c80dbe6b8601297ccfbb7520c165ba57e4a38'
persistent=Path('/Users/a32107/polymarket/research/linux_native/runs')/datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ')
persistent.mkdir(mode=0o700,parents=True,exist_ok=False)
shutil.copy2(archive,persistent/'raw-reports.tar.gz');shutil.copy2(archive,dest/'raw-reports.tar.gz')
with tarfile.open(archive) as source:
 for member in source:
  assert (member.name == 'reports' or member.name.startswith('reports/')) and '..' not in Path(member.name).parts and (member.isfile() or member.isdir()),member.name
 source.extractall(persistent,filter='data')
(work/'persistent-results-path.txt').write_text(str(persistent)+'\n');reports=persistent/'reports'
def copy(name,target=None):
 output=dest/(target or name);output.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(reports/name,output)
def read(name):return json.loads((reports/name).read_text())
def properties(name):return dict(line.split('=',1) for line in (reports/name).read_text().splitlines() if '=' in line)
main=read('run02/summary.json');matrix=read('full-kill-matrix.json');assert main['complete'] and main['passed'] and main['bundle_unchanged'] and matrix['complete'] and matrix['passed']
assert all(item['complete'] and item['exit_code']==0 for item in main['checks'])
results=[]
for item in main['checks']:
 if not item['name'].startswith('rust-'):continue
 stdout=reports/'run02'/(item['name']+'.stdout');stderr=stdout.with_suffix('.stderr')
 matches=re.findall(r'test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;',stdout.read_text());assert matches
 passed,failed,ignored=map(int,matches[-1]);assert failed==0
 results.append(dict(name=item['name'],passed=passed,failed=failed,ignored=ignored,elapsed_seconds=item['elapsed_seconds'],stdout_sha256=hashlib.sha256(stdout.read_bytes()).hexdigest(),stderr_sha256=hashlib.sha256(stderr.read_bytes()).hexdigest()))
for profile in ['debug','release']:
 rows=[x for x in results if x['name'].startswith('rust-'+profile+'-')]
 assert len(rows)==71 and sum(x['passed'] for x in rows)==731 and sum(x['ignored'] for x in rows)==13
 expected=json.loads((repo/'fixtures/capture-replay/expected.json').read_text());actual=read('run02/frozen-'+profile+'/result.json')
 assert actual['state_sha256']==expected['state_sha256'] and actual['counts']==expected['counts']
 for file in ['result.json','comparison.json','provenance.json']:copy('run02/frozen-'+profile+'/'+file)
 for name in ['recorder-','paired-parameters-','paired-budget-','paired-crash-']:copy('run02/'+name+profile+'.json')
 for name in ['runtime-','recorder-','paired-parameters-','paired-budget-','paired-crash-']:copy('run02/'+name+profile+'.stdout')
 for suffix in ['stdout','stderr']:copy('patched-torn-'+profile+'.'+suffix);copy('full-kill-'+profile+'.'+suffix)
 copy('run02/rust-'+profile+'-44-venue.stdout')
for name in ['run01/summary.json','run01/rust-debug-30-torn_kill.stdout','run01/rust-debug-30-torn_kill.stderr','run02/summary.json','run02/ignored-debug.json','run02/live-loopback/summary.json','run02/live-loopback/capture-report.json','run02/live-loopback/replay-0/result.json','run02/live-loopback/replay-1/result.json','run02/projection-tests.stderr','environment.json','services-before.txt','services-after-main.txt','services-after-all.txt','test-unit-cleanup.txt','unit-run01-final.txt','unit-run02-final.txt','matrix-unit-final.txt','matrix-io-max.txt','full-kill-matrix.json','patched-torn.json','harness-probe.json','probe_harness.py','probe-unit-final.txt','test-patch-applied.json']:
 copy(name)
for name in ['run-full-matrix.py','run-full-matrix.sh']:shutil.copy2(work/name,dest/name)
(dest/'rust-results.json').write_text(json.dumps(results,indent=2)+'\n')
def services(name):
 return {block['Id']:{key:block[key] for key in ['MainPID','ActiveState']} for raw in (reports/name).read_text().strip().split('\n\n') if (block:=dict(line.split('=',1) for line in raw.splitlines() if '=' in line))}
before=services('services-before.txt');after=services('services-after-all.txt');assert before==after and all(x['ActiveState']=='active' for x in after.values())
cleanup=(reports/'test-unit-cleanup.txt').read_text();assert cleanup.count('MainPID=0')==cleanup.count('LoadState=not-found')==4
rows=[row for profile in matrix['profiles'] for row in profile['matrix']]
assert all(row['violations']==row['refused']==0 for row in rows)
validation=dict(passed=True,source_base_commit=main['source_base_commit'],main_manifest_sha256=main['bundle_manifest_sha256'],raw_reports_archive_sha256=archive_hash,raw_reports_archive_bytes=archive.stat().st_size,persistent_results=str(persistent),main_checks=len(main['checks']),main_elapsed_seconds=main['elapsed_seconds'],rust_tests=main['rust_tests'],main_unit=properties('unit-run02-final.txt'),matrix_unit=properties('matrix-unit-final.txt'),sigkill_totals={key:sum(row[key] for row in rows) for key in ['kills','ok','refused','violations','skipped','dropped']},existing_services=after,test_units_removed=True,real_orders=False,real_reference_access=False,independent_fill_calibration=False,fvm_qualified=False)
(dest/'validation.json').write_text(json.dumps(validation,indent=2)+'\n')
print(json.dumps(validation,indent=2));print('live loopback',json.dumps(read('run02/live-loopback/summary.json')))
