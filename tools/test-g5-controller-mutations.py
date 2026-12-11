#!/usr/bin/env python3
"""Run deliberately broken copies; compilation errors are not behavioral kills."""
import argparse, json, os, shutil, subprocess
from pathlib import Path

def main():
    a=argparse.ArgumentParser();a.add_argument('--root',type=Path,default=Path(__file__).resolve().parents[1]);a.add_argument('--output',type=Path,required=True);a.add_argument('--only',default='');args=a.parse_args()
    root=args.root.resolve();out=args.output.resolve();out.mkdir(parents=True,exist_ok=True);copy=out/'source'
    if copy.exists():raise SystemExit('output/source already exists; choose a fresh output')
    ignore=shutil.ignore_patterns('.git','target','node_modules','dist','gen')
    for d in ['apps/desktop','crates']:shutil.copytree(root/d,copy/d,ignore=ignore)
    prefix='apps/desktop/crates/'
    cases=[]
    def add(name,file,old,new,package,filter=''):
        cases.append((name,prefix+file,old,new,package,filter))
    credit='rf-ui-core/src/credit.rs'
    add('credit-byte-cap',credit,'total.saturating_add(bytes) > bl','false','rf-ui-core','credit::')
    add('credit-count-cap',credit,'count >= cl','false','rf-ui-core','credit::')
    add('large-fetch-not-charged',credit,'self.bytes += bytes;','self.bytes += if bytes >= 8192 { 0 } else { bytes };','rf-ui-core','credit::')
    add('ack-ignore-generation',credit,'r.attach_generation.0 != self.generation || r.view_epoch.0 != self.generation','false','rf-ui-core','credit::')
    add('ack-ignore-proof',credit,'found |= sent.seq == a.seq.0 && valid;','found |= sent.seq == a.seq.0 || valid;','rf-ui-core','credit::')
    add('ack-cumulative',credit,'a.seq.0 == sent.seq','a.seq.0 >= sent.seq','rf-ui-core','credit::')
    add('required-fit-skipped',credit,'if !self.fits_snapshot(bytes) {','if false {','rf-ui-core','credit::recovery_fit_tests')
    add('retired-debt-reset',credit,'self.retired_bytes += self.bytes;','self.retired_bytes += 0;','rf-ui-core','credit::')
    add('proof-consumed-twice',credit,'!remove\n','true\n','rf-ui-core','credit::')
    add('recovery-without-destroy','rf-ui-core/src/recovery.rs','|| !observed_destroyed || !manager_absent','|| false','rf-ui-core','recovery::')
    add('recovery-automatic-loop','rf-ui-core/src/recovery.rs','(!manual && self.automatic_used)','false','rf-ui-core','recovery::')
    add('control-lifetime-quota','rf-ui-core/src/control.rs','invoke && b.full >= 4','false','rf-ui-core','control::')
    add('operation-token-rotation','rf-ui-core/src/ledger.rs','op.ack = Some((self.epoch, 0, token));','let _ = token; op.ack = Some((self.epoch, 0, opaque()));','rf-ui-core','terminal_token_survives')
    native='rf-native-review/src/lib.rs'
    add('native-arm-599',native,'ARM_MS: u64 = 600','ARM_MS: u64 = 599','rf-native-review','arming_599')
    add('native-accept-keyboard',native,'Source::Pointer | Source::ExplicitAx)','Source::Pointer | Source::ExplicitAx | Source::Keyboard)','rf-native-review','keyboard_unknown')
    add('native-accept-repeat',native,'|| f.repeat','|| false','rf-native-review','keyboard_unknown')
    add('native-ignore-binding',native,'review.binding != *binding || review.terminal','review.terminal','rf-native-review','focus_loss')
    client='rf-engine-client/src/codex.rs'
    add('form-drop-constraints',client,'constraints: field_constraints(field)?,','constraints: Default::default(),','rf-engine-client','g5_native_data_tests')
    add('form-number-string',client,'CodexValue::Number(number) => json!(number.value()),','CodexValue::Number(number) => json!(number.value().to_string()),','rf-engine-client','numeric_and_enum')
    add('form-array-string',client,'CodexValue::Strings(values) => json!(values),','CodexValue::Strings(values) => json!(values.join(",")),','rf-engine-client','numeric_and_enum')
    add('read-structure-dropped',client,'item.kind = CodexItemKind::CommandReads(reads);','let _ = reads;','rf-engine-client','schema_constraints')
    add('read-path-dropped',client,'path: opt_str(action, "path").ok()?,','path: None,','rf-engine-client','schema_constraints')
    add('native-raw-budget-skipped',client,'+ request.native_params.as_str().len()', '+ 0','rf-engine-client','retained_native_data')
    add('native-schema-budget-skipped',client,'+ opt(&c.pattern)', '+ 0','rf-engine-client','retained_native_data')
    add('native-read-budget-skipped',client,'+ r.command.len()', '+ 0','rf-engine-client','retained_native_data')
    add('held-read-budget-skipped','rf-code-state/src/state/codex.rs','+ r.command.len()', '+ 0','rf-code-state','g5_read_budget_tests')
    add('unsupported-schema-accepted',native,'f.constraints.pattern.is_some() || f.constraints.format.is_some()', 'false','rf-native-review','unsupported_pattern_or_format')
    if args.only: cases=[c for c in cases if args.only in c[0]]
    env=dict(os.environ);env['CARGO_NET_OFFLINE']='true';env['CARGO_TARGET_DIR']=str(out/'target')
    def run(name,package=None,filter=''):
        cmd=['cargo','test','--locked','--offline']
        if package:cmd+=['-p',package]
        else:
            for p in ['rf-ui-core','rf-native-review','rf-engine-client','rf-code-state']:cmd+=['-p',p]
        cmd+=['--lib']
        if filter:cmd+=[filter]
        result=subprocess.run(cmd,cwd=copy/'apps/desktop',env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,text=True,timeout=300)
        (out/(name+'.log')).write_text(result.stdout)
        return result
    baseline=run('baseline')
    if baseline.returncode:raise SystemExit('baseline failed; see baseline.log')
    results=[]
    for name,file,old,new,package,filter in cases:
        path=copy/file;source=path.read_text()
        if source.count(old)!=1:raise SystemExit(name+': mutation anchor count '+str(source.count(old)))
        try:
            path.write_text(source.replace(old,new));result=run(name,package,filter)
            behavioral=result.returncode!=0 and 'test result: FAILED' in result.stdout and 'error[E' not in result.stdout
            status='KILLED' if behavioral else 'SURVIVED' if result.returncode==0 else 'INVALID'
            results.append({'name':name,'status':status,'returncode':result.returncode});print(name,status,flush=True)
        finally:path.write_text(source)
    (out/'results.json').write_text(json.dumps(results,indent=2)+'\n')
    print(json.dumps({'total':len(results),'killed':sum(r['status']=='KILLED' for r in results)}),flush=True)
    raise SystemExit(any(r['status']!='KILLED' for r in results))
if __name__=='__main__':main()
