# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""An old mapping stays open during three cross-process generation changes."""
from pathlib import Path
import mmap, subprocess, sys, tempfile

exe=Path("rust/target/release/examples/publish.exe")
root=Path(sys.argv[1])
with tempfile.TemporaryDirectory() as tmp:
    for i in range(1,5):
        phase="initial" if i%2 else "sync"
        expected=f"{i} true false" if i%2 else f"{i} false true"
        def check(*args):
            actual=subprocess.check_output([exe,tmp,str(i),*args],text=True).strip()
            assert actual==expected,(actual,expected)
        if i==1:
            check(root/"0-initial.db")
            continue
        old=Path(tmp)/f"{i-1}.csr"
        with old.open("rb") as f, mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ) as mapping:
            before=mapping[:]
            check(root/f"0-{phase}.db")
            check()
            assert mapping[:]==before
            assert (Path(tmp)/f"{i}.csr").read_bytes()!=before
            print(f"PASS generation {i-1} mapped unchanged, new reader selected {i} ({phase})")
