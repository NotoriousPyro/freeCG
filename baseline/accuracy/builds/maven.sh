#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# maven.sh PROJECT OUT [PROFILE...]: what Maven says about the modules of a build, see
# MavenJudge.java. Runs in a container of Maven 3.9 with the project at /src (read only). Maven reads the
# projects once as they are, and once more for each profile. Nothing is compiled or tested.
set -e
here=$(cd "$(dirname "$0")" && pwd) out=$2 work=/work/$1
shift 2
[ -d "$work" ] || git clone -q -c advice.detachedHead=false -c safe.directory='*' "/src/$(basename "$work")" "$work"
mkdir -p /tmp/judge/META-INF/plexus
javac -nowarn -d /tmp/judge -cp "$MAVEN_HOME/lib/*" "$here/MavenJudge.java"
cat > /tmp/judge/META-INF/plexus/components.xml <<X
<component-set><components><component>
<role>org.apache.maven.AbstractMavenLifecycleParticipant</role><role-hint>judge</role-hint>
<implementation>MavenJudge</implementation>
</component></components></component-set>
X
jar cf /tmp/judge.jar -C /tmp/judge .
rm -f "$out"
cd "$work"
for profile in "" "$@"; do
  mvn -B -q ${OFFLINE:+-o} -Dmaven.ext.class.path=/tmp/judge.jar -Djudge.root="$work" -Djudge.out="$out" \
    ${profile:+-P$profile} help:help > /tmp/log.txt 2>&1 || { echo "profile '$profile' failed"; grep ERROR /tmp/log.txt | head -5; }
done
sort -u "$out" -o "$out"
cut -f1 "$out" | sort | uniq -c
