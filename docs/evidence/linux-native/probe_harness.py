import json,os,pathlib,subprocess,tempfile
binary='/private/tmp/pm-rs-linux-226483e/target/x86_64-unknown-linux-gnu/debug/deps/torn_kill-fbc871aa55929b5a'
results=[]
with tempfile.TemporaryDirectory(prefix='pm-harness-probe-') as directory:
 env=dict(os.environ,PM_JOURNAL_KILL_DIR=directory,PM_JOURNAL_KILL_RUN='7',PM_JOURNAL_KILL_SIZE='64',PM_JOURNAL_KILL_PER='10')
 writer=subprocess.Popen([binary,'--exact','child_writer','--nocapture'],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
 try:
  prefix=[]
  while True:
   line=writer.stdout.readline()
   if not line:raise RuntimeError('writer ended before ACK')
   prefix.append(line)
   if 'ACK ' in line:break
 finally:
  writer.kill();writer.communicate(timeout=5)
 for extra in [[],['--format=terse']]:
  child=subprocess.run([binary,'--exact','child_check','--nocapture',*extra],env=env,capture_output=True,text=True,timeout=5)
  results.append(dict(arguments=extra,exit_code=child.returncode,stdout=child.stdout,stderr=child.stderr,protocol_line_found=any(line.startswith('CHECK ') for line in child.stdout.splitlines())))
print(json.dumps(dict(writer_prefix=prefix,results=results),indent=2))
