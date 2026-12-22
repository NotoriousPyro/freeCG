# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Let the packages of a checkout use each other instead of published versions.

python baseline/dart-audit/local_packages.py ROOT

Run it after `dart pub get` and before oracle/. It points every package_config.json
below ROOT at the packages that ROOT contains.
"""
import json, os, pathlib, re, sys

root = pathlib.Path(sys.argv[1]).resolve()
own, configs = {}, []
for folder, folders, files in os.walk(root):
    if ".dart_tool" in folders:
        configs.append(pathlib.Path(folder, ".dart_tool", "package_config.json"))
    folders[:] = [f for f in folders if not f.startswith(".") and f != "build"]
    if "pubspec.yaml" in files and "lib" in folders:
        text = pathlib.Path(folder, "pubspec.yaml").read_text(encoding="utf-8")
        name = re.search(r"^name:\s*['\"]?(\w+)", text, re.M)
        if name:
            own.setdefault(name[1], []).append(pathlib.Path(folder))
for path in filter(pathlib.Path.is_file, configs):
    config = json.loads(path.read_text(encoding="utf-8"))
    for package in config["packages"]:
        found = own.get(package["name"], [])
        if len(found) == 1:
            package["rootUri"] = found[0].as_uri()
    path.write_text(json.dumps(config), encoding="utf-8")
print(len(own), "packages,", len(configs), "configurations")
