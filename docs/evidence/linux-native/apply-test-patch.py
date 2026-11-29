import hashlib,json,pathlib,shutil,tarfile
root=pathlib.Path('/private/tmp/pm-rs-linux-226483e')
def digest(p):
 h=hashlib.sha256()
 with p.open('rb') as f:
  for b in iter(lambda:f.read(1024**2),b''):h.update(b)
 return h.hexdigest()
def verify(m):
 for name,item in m['files'].items():
  p=root/name
  assert p.is_file() and not p.is_symlink() and root in p.resolve().parents,name
  assert p.stat().st_size==item['bytes'] and digest(p)==item['sha256'],name
assert digest(root/'bundle-manifest.json')=='b63e28c1c9bcd40193cf2fd41f70dffd97a108c2f61b2a160acd3f7253cb66cd'
assert digest(root/'test-patch.tar.gz')=='29fda0dafa7c9e245fbe5b1e77cbff8899098f1c6c5040ed206019a862f86b9d'
old=json.loads((root/'bundle-manifest.json').read_text());verify(old)
stage=root/'patch-stage';stage.mkdir(mode=0o700)
with tarfile.open(root/'test-patch.tar.gz','r:gz') as archive:
 names=['target/x86_64-unknown-linux-gnu/debug/deps/torn_kill-fbc871aa55929b5a','target/x86_64-unknown-linux-gnu/release/deps/torn_kill-00d81be2cdfa01e4','source/crates/pm-journal/tests/torn_kill.rs','source/docs/LINUX_ACCEPTANCE_DESIGN.md','bundle-manifest.json']
 assert set(archive.getnames())==set(names)
 for name in names:
  member=archive.getmember(name);assert member.isfile()
  path=stage/name;path.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
  with archive.extractfile(member) as source,path.open('xb') as target:shutil.copyfileobj(source,target)
  path.chmod(member.mode & 0o700)
assert digest(stage/'bundle-manifest.json')=='d4f996787a7406418473c247e34d7ff758311849cfcdd53eb9d34d1eb37544e3'
new=json.loads((stage/'bundle-manifest.json').read_text())
for name in names[:-1]:
 assert digest(stage/name)==new['files'][name]['sha256'],name
shutil.copy2(root/'bundle-manifest.json',root/'reports/run01/bundle-manifest.json')
for name in names:(stage/name).replace(root/name)
verify(new)
assert new['programs']==old['programs']
for programs in old['programs'].values():
 for name in programs.values():assert new['files'][name]==old['files'][name],name
(root/'reports/test-patch-applied.json').write_text(json.dumps(dict(passed=True,parent_verified=True,patched_verified=True,production_programs_unchanged=True,manifest_sha256=digest(root/'bundle-manifest.json')),indent=2)+'\n')
print('Verified parent and patched bundles; all eight application programs unchanged.')
