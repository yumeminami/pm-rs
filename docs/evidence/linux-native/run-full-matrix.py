import hashlib,json,pathlib,re,subprocess,time
root=pathlib.Path('/private/tmp/pm-rs-linux-226483e');reports=root/'reports'
data=(root/'bundle-manifest.json').read_bytes()
assert hashlib.sha256(data).hexdigest()=='d4f996787a7406418473c247e34d7ff758311849cfcdd53eb9d34d1eb37544e3'
manifest=json.loads(data)
summary=dict(passed=False,complete=False,manifest_sha256=hashlib.sha256(data).hexdigest(),profiles=[],real_orders=False)
def save():(reports/'full-kill-matrix.json').write_text(json.dumps(summary,indent=2)+'\n')
try:
 for profile in ['debug','release']:
  name=next(item['path'] for item in manifest['tests'][profile] if item['target']=='torn_kill');binary=root/name
  assert hashlib.sha256(binary.read_bytes()).hexdigest()==manifest['files'][name]['sha256']
  command=[str(binary),'--exact','kill_full_matrix','--ignored','--nocapture','--test-threads=1','--format=terse']
  item=dict(profile=profile,command=command,complete=False,binary_sha256=manifest['files'][name]['sha256']);summary['profiles'].append(item);save()
  started=time.monotonic();outpath=reports/('full-kill-'+profile+'.stdout')
  with outpath.open('wb') as out,(reports/('full-kill-'+profile+'.stderr')).open('wb') as err:
   result=subprocess.run(command,stdout=out,stderr=err,timeout=600)
  item.update(complete=True,exit_code=result.returncode,elapsed_seconds=time.monotonic()-started);save()
  assert result.returncode==0,profile
  rows=[dict((key,int(value)) for key,value in re.findall(r'(\w+)=(\d+)',line)) for line in outpath.read_text().splitlines() if line.startswith('RESULT ')]
  assert [row['kills'] for row in rows]==[500,300,300],rows
  assert all(row['ok']>0 and row['ok']+row['skipped']==row['kills'] and row['refused']==row['violations']==0 for row in rows),rows
  assert hashlib.sha256(binary.read_bytes()).hexdigest()==item['binary_sha256']
  item['matrix']=rows;save()
 summary.update(complete=True,passed=True);save()
except BaseException as error:
 summary.update(complete=True,error=repr(error));save();raise
print(json.dumps(summary))
