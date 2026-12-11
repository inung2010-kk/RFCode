#!/usr/bin/env python3
"""CI source boundary for the single-file AppKit adapter; no dependencies or network."""
import argparse,json,re,shutil,tempfile
from pathlib import Path
OS='apps/desktop/crates/rf-native-review-macos'
PURE='apps/desktop/crates/rf-native-review'
def check(root):
    root=Path(root);errors=[];os=root/OS;pure=root/PURE
    sources=list(os.rglob('*.rs'))
    if [p.relative_to(os).as_posix() for p in sources]!=['src/macos_panel.rs']:errors.append('OS source allowlist')
    if (os/'build.rs').exists():errors.append('OS build script')
    manifest=(os/'Cargo.toml').read_text()
    if 'path = "src/macos_panel.rs"' not in manifest or re.search(r'proc-macro\s*=\s*true|^build\s*=',manifest,re.M):errors.append('OS manifest')
    for p in sources:
        text=p.read_text()
        if p.is_symlink():errors.append('source symlink')
        if p.name=='macos_panel.rs':
            start=text.find('    fn defer_dispose(');end=text.find('    fn dispose(')
            retirement=text[start:end] if 0<=start<end else ''
            if 'p.window.orderOut(None);' not in retirement or retirement.find('p.window.orderOut(None);') > retirement.find('let delegate'):errors.append('hide before deferred release')
        if re.search(r'new_unchecked|unsafe\s+impl[^\n]*(?:Send|Sync)|include!|no_mangle|export_name|link_section|#\s*\[\s*path\s*=|\bmod\s+\w+\s*;',text):errors.append('OS source escape')
    for p in pure.rglob('*.rs'):
        text=p.read_text()
        code=re.sub(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"','',text,flags=re.S)
        if re.search(r'\bunsafe\b|\b(?:allow|expect)\s*\(\s*unsafe_code|new_unchecked|include!',code):errors.append('pure unsafe escape')
    if '#![forbid(unsafe_code)]' not in (pure/'src/lib.rs').read_text():errors.append('pure forbid missing')
    return sorted(set(errors))
def self_test(root):
    with tempfile.TemporaryDirectory(prefix='rf-native-static-') as tmp:
        root=Path(root);copy=Path(tmp)
        for path in [OS,PURE]:shutil.copytree(root/path,copy/path)
        assert not check(copy)
        p=copy/OS/'src/escape.rs';p.write_text('#![allow(unsafe_code)]\npub fn escape(){}');assert check(copy);p.unlink()
        p=copy/OS/'src/macos_panel.rs';original=p.read_text()
        for extra in ['\nunsafe impl Send for Escape {}','\nfn f(){MainThreadMarker::new_unchecked();}','\ninclude!("generated.rs");','\n#[unsafe(no_mangle)] pub fn escaped(){}']:
            p.write_text(original+extra);assert check(copy)
        p.write_text(original.replace('p.window.orderOut(None);','',1));assert check(copy)
        p.write_text(original)
        p=copy/PURE/'src/escape.rs';p.write_text('#![allow(unsafe_code)]\npub fn f(){unsafe{}}');assert check(copy)
    return 7
if __name__=='__main__':
    a=argparse.ArgumentParser();a.add_argument('root',nargs='?',default=str(Path(__file__).resolve().parents[1]));a.add_argument('--self-test',action='store_true');args=a.parse_args()
    errors=check(args.root);result={'status':'FAIL' if errors else 'PASS','errors':errors}
    if args.self_test and not errors:result['bypassMutantsKilled']=self_test(args.root)
    print(json.dumps(result,sort_keys=True));raise SystemExit(bool(errors))
