# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Archive a release directory: .zip on Windows, .tar.gz elsewhere.

python rust/package.py DIRECTORY
"""
import os, pathlib, shutil, sys

directory = pathlib.Path(sys.argv[1]).resolve()
print(shutil.make_archive(str(directory), "zip" if os.name == "nt" else "gztar", directory.parent, directory.name))
