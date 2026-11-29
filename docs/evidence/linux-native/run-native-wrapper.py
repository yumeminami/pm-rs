import hashlib,json,os,pathlib,subprocess,time
root=pathlib.Path('/private/tmp/pm-rs-linux-226483e');reports=root/'reports'
data=(root/'bundle-manifest.json').read_bytes()
assert hashlib.sha256(data).hexdigest()=='d4f996787a7406418473c247e34d7ff758311849cfcdd53eb9d34d1eb37544e3'
manifest=json.loads(data);results=[]
for profile in ['debug','release']:
 name=next(item['path'] for item in manifest['tests'][profile] if item['target']=='torn_kill')
 binary=root/name
 assert hashlib.sha256(binary.read_bytes()).hexdigest()==manifest['files'][name]['sha256']
 started=time.monotonic()
 with (reports/('patched-torn-'+profile+'.stdout')).open('wb') as out,(reports/('patched-torn-'+profile+'.stderr')).open('wb') as err:
  result=subprocess.run([str(binary),'--test-threads=1'],stdout=out,stderr=err,timeout=180)
 results.append(dict(profile=profile,exit_code=result.returncode,elapsed_seconds=time.monotonic()-started,binary_sha256=manifest['files'][name]['sha256']))
 (reports/'patched-torn.json').write_text(json.dumps(results,indent=2)+'\n')
 assert result.returncode==0,profile
os.execv('/usr/bin/python3',['/usr/bin/python3',str(root/'source/scripts/linux_acceptance.py'),'--bundle',str(root),'--output',str(reports/'run02')])
