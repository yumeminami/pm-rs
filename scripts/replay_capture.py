#!/usr/bin/env python3
"""Verify a recorder archive and replay its actual inputs through the paired owner.

Requires --diagnostic to execute; no real orders, external reads or fitted params.
Results are conditional Python comparisons, never FVM/fill/performance qualification.
"""
import argparse
import json
from pathlib import Path
import subprocess
import time
from capture_projection import admission, catalog, project, require, sha256
from compare_paired_audit import compare


def source_revision():
    root = Path(__file__).resolve().parents[1]
    def git(*arguments):
        result = subprocess.run(['git','-C',str(root),*arguments],capture_output=True,text=True,timeout=10)
        return result.stdout.strip() if result.returncode == 0 else None
    try:
        top = git('rev-parse','--show-toplevel')
        revision = git('rev-parse','HEAD') if top and Path(top).resolve() == root else None
    except (OSError, subprocess.TimeoutExpired):
        revision = None
    return dict(base_commit=revision,source_revision_mode='git_checkout' if revision else 'unavailable_in_package')


def run(capture, output, recorder, engine, parameters, cash_micros, diagnostic):
    capture, output = capture.resolve(), output.resolve()
    require(capture != output and capture not in output.parents, 'output must be outside capture')
    recorder, engine = recorder.resolve(), engine.resolve()
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    def save(name, value):
        path = output/name; path.write_text(json.dumps(value,indent=2)+'\n'); return path
    def call(binary, *args):
        result = subprocess.run([str(binary),*map(str,args)],capture_output=True,text=True,timeout=600)
        require(result.returncode == 0, f'{args[0]} failed: {result.stderr[-2000:]}')
        return json.loads(result.stdout)
    started = time.monotonic()
    provenance = dict(**source_revision(),
        recorder_sha256=sha256(recorder), engine_sha256=sha256(engine),
        parameters_sha256=sha256(parameters), scripts_sha256={name:sha256(Path(__file__).with_name(name))
            for name in ('replay_capture.py','capture_projection.py','compare_paired_audit.py')},
        real_orders=False, synthetic_opening_cash_micros=cash_micros, diagnostic=diagnostic)
    save('provenance.json',provenance)
    report = call(recorder,'verify',capture); save('capture-quality.json',report)
    blockers = admission(report)
    quality = dict(initial_admission_passed=not blockers, eligible_for_diagnostic=False, blockers=blockers,
        strategy_qualified=False, fvm_qualified=False, fill_calibrated=False,
        conventions=['capture owner order; UTC ceiling to ms; monotonic age ceiling to ms',
            'fixed observed market universe; links offline until recorded connection',
            'synthetic 250ms idle scheduler; facts precede equal-time clock',
            'one synthetic shared cash account; no settlement or account reset',
            'recorded gaps and invalid books retain existing resnapshot fences',
            'pinned Python compared on actual Rust pre-decision states, not an independent Python account'])
    save('quality.json',quality)
    if blockers or not diagnostic:
        result = dict(status='rejected' if blockers else 'diagnostic_not_requested', blockers=blockers,
            strategy_qualified=False, fvm_qualified=False, fill_calibrated=False, output=str(output))
        save('result.json',result)
        return result, 2
    require(parameters.stat().st_size <= 8192, 'parameter file bound')
    document = json.loads(parameters.read_text()); params_path = save('parameters.json',document)
    exported = output/'capture.jsonl'
    require(call(recorder,'export',capture,exported) == report, 'capture changed after verification')
    plan = catalog(exported,document,cash_micros)
    needed = {symbol+'/'+channel for symbol in plan['sources']['symbols'] for channel in ('price.crypto','price.crypto.twap')}
    require(needed <= set(report['reference_series']), 'missing reference channels')
    save('projection-plan.json',plan)
    projection = project(exported,plan,output/'events.jsonl',output/'event-origins.jsonl')
    save('projection.json',projection)
    quality['eligible_for_diagnostic'] = True
    save('quality.json',quality)
    journal = output/'journal'
    call(engine,'paired-init',journal,save('config.json',plan['config']))
    current = call(engine,'paired-parameters',journal)
    call(engine,'paired-configure',journal,plan['start_ms'],current['sha256'],params_path)
    actual = call(engine,'paired-apply-lines',journal,output/'events.jsonl'); save('account.json',actual)
    require(actual['sequence'] == projection['last_sequence'], 'applied sequence differs from projection')
    replay = call(engine,'paired-resim',journal)
    require(replay['resimulation_verified'] and replay['state_sha256'] == actual['state_sha256'], 'resimulation differs')
    footer = call(engine,'paired-audit',journal,output/'audit.jsonl')
    require(footer['state_sha256'] == actual['state_sha256'], 'audit state differs')
    comparison = compare(output/'audit.jsonl'); save('comparison.json',comparison)
    require(sha256(recorder) == provenance['recorder_sha256'] and sha256(engine) == provenance['engine_sha256']
        and sha256(parameters) == provenance['parameters_sha256'], 'binary or parameter file changed during replay')
    result = dict(status='compared' if comparison['passed'] else 'mismatch',
        comparison_matches=comparison['passed'], conformance_status=comparison['conformance_status'],
        counts=comparison['counts'], state_sha256=actual['state_sha256'], sequence=actual['sequence'],
        elapsed_seconds=time.monotonic()-started, source_payload_sha256=report['payload_sha256'],
        strategy_qualified=False,fvm_qualified=False,fill_calibrated=False)
    save('result.json',result)
    return result, 0 if comparison['passed'] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('capture',type=Path)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--parameters',type=Path,required=True)
    parser.add_argument('--recorder',type=Path,default=Path('target/release/pm-recorder'))
    parser.add_argument('--engine',type=Path,default=Path('target/release/pm-engine'))
    parser.add_argument('--cash-micros',type=int,default=200_000_000)
    parser.add_argument('--diagnostic',action='store_true')
    args = parser.parse_args()
    result, code = run(args.capture,args.output,args.recorder,args.engine,args.parameters,args.cash_micros,args.diagnostic)
    print(json.dumps(result)); return code


if __name__ == '__main__':
    raise SystemExit(main())
