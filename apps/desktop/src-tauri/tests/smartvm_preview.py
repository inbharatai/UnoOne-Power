"""Offline: run the pure preview decision test without a desktop or worker."""
import os
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
source = (root / 'src/smartvm_tool.rs').read_text(encoding='utf-8')
start = source.index('fn preview_stage(')
test = source.index('    #[test]\n    fn preview_never_confuses_capacity')
suite = (source[start:source.index('/// No user module', start)]
         + source[test:source.index('    #[test]\n    fn direct_execution', test)])
with tempfile.TemporaryDirectory(dir=root) as tmp:
    binary = Path(tmp) / 'smartvm-preview.exe'
    subprocess.run(['rustc', '--edition=2021', '--test', '-', '-o', binary],
                   input=suite, text=True, check=True, env={**os.environ, 'TMPDIR': tmp})
    subprocess.run([binary], check=True)
