#!/bin/bash
# build.sh : checks, tests and builds the tool -> out/shave12. Needs blood 0.0.26. Its temporary files stay in this folder.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p out tmp
export TMPDIR=$PWD/tmp BLOOD_JOBS="${BLOOD_JOBS:-6}"
blood check
blood test
blood build shave12.main --release -o out/shave12
