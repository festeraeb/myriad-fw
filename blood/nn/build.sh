#!/usr/bin/env bash
# build.sh : checks, tests and builds the program -> out/shave-nn. Needs blood 0.0.26. Temporary files stay in this folder.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p out tmp
export TMPDIR=$PWD/tmp BLOOD_JOBS="${BLOOD_JOBS:-6}"
./data.sh
blood check
blood test
blood build shave_nn.main --release -o out/shave-nn
