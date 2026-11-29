import copy,hashlib,json,pathlib,shutil,subprocess,tarfile
root=pathlib.Path('/tmp/pm-rs-linux-226483e').resolve();repo=pathlib.Path('/Users/a32107/polymarket/pm-rs')
objcopy=pathlib.Path('/tmp/pm-rs-review-rustup/toolchains/1.93.0-aarch64-apple-darwin/lib/rustlib/aarch64-apple-darwin/bin/llvm-objcopy')
def digest(p):
 h=hashlib.sha256()
 with p.open('rb') as f:
  for b in iter(lambda:f.read(1024**2),b''):h.update(b)
 return h.hexdigest()
def info(p):return dict(bytes=p.stat().st_size,sha256=digest(p))
def text_hash(p):
 temp=root/'text-section.tmp';subprocess.run([str(objcopy),'--dump-section','.text='+str(temp),str(p)],check=True,capture_output=True)
 value=digest(temp);temp.unlink();return value
original=repo/'docs/evidence/linux-native/bundle-manifest.json';old=json.loads(original.read_text());new=copy.deepcopy(old)
changed=[]
# Cargo relinks normal program aliases from its unstripped cached artifacts.
# Restore the exact already accepted images, rather than changing their provenance.
for programs in old['programs'].values():
 for name in programs.values():
  binary=root/name
  if info(binary)==old['files'][name]:continue
  assert digest(binary)==old['transforms'][name]['before']['sha256'],name
  subprocess.run([str(objcopy),'--strip-debug',str(binary)],check=True,capture_output=True)
  assert info(binary)==old['files'][name],name
for profile in ['debug','release']:
 rows=[json.loads(line) for line in (root/f'torn-patch-{profile}-build.jsonl').read_text().splitlines() if line.startswith('{')]
 artifact=next(row for row in rows if row.get('executable') and row.get('profile',{}).get('test') and row['target']['name']=='torn_kill')
 binary=pathlib.Path(artifact['executable']).resolve();name=str(binary.relative_to(root))
 entry=next(row for row in new['tests'][profile] if row['target']=='torn_kill')
 assert name==entry['path'],(name,entry)
 before=dict(**info(binary),text_sha256=text_hash(binary))
 subprocess.run([str(objcopy),'--strip-debug',str(binary)],check=True,capture_output=True)
 after=dict(**info(binary),text_sha256=text_hash(binary));assert before['text_sha256']==after['text_sha256']
 new['transforms'][name]=dict(before=before,after=after);new['files'][name]=info(binary);changed.append(name)
for name in ['crates/pm-journal/tests/torn_kill.rs','docs/LINUX_ACCEPTANCE_DESIGN.md']:
 shutil.copy2(repo/name,root/'source'/name);new['source_changes'][name]=digest(root/'source'/name)
 relative='source/'+name;new['files'][relative]=info(root/relative);changed.append(relative)
for name,entry in new['files'].items():
 assert info(root/name)==entry,'unexpected source/artifact drift: '+name
new['native_test_patch']=dict(parent_manifest_sha256=digest(original),parent_archive_sha256=json.loads((root/'package-transfer.log').read_text())['archive_sha256'],changed_files=changed,reason='Pin terse serial libtest child output; preserve strict ACK/CHECK framing and durability assertions.',build_commands='Repeat original workspace all-feature test --no-run in Debug and Release; only torn_kill recompiled.')
for name in ['torn-patch-debug-build.jsonl','torn-patch-debug-build.log','torn-patch-release-build.jsonl','torn-patch-release-build.log','torn-patch-macos-debug.log','torn-patch-macos-release.log','torn-patch-clippy.log']:
 new['build_logs'][name]=digest(root/name)
(root/'bundle-manifest-run01.json').write_bytes(original.read_bytes())
(root/'bundle-manifest.json').write_text(json.dumps(new,indent=2,sort_keys=True)+'\n')
with tarfile.open(root/'test-patch.tar.gz','w:gz') as archive:
 for name in [*changed,'bundle-manifest.json']:archive.add(root/name,arcname=name,recursive=False)
report=dict(parent_manifest_sha256=digest(original),manifest_sha256=digest(root/'bundle-manifest.json'),archive=info(root/'test-patch.tar.gz'),files={name:info(root/name) for name in [*changed,'bundle-manifest.json']})
(root/'test-patch.json').write_text(json.dumps(report,indent=2)+'\n');print(json.dumps(report))
