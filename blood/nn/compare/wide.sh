#!/usr/bin/env bash
# wide.sh [FROM] [TO] [chip|layers]: the random networks FROM to TO of wide.py, in $JOBS processes (6). Exit code 1 if a file or
# a refusal differs; the network then stays in tmp/wide.
. "$(dirname "$0")/common.sh"
helpers facts
from=${1:-0} to=${2:-200} t=tmp/wide
rm -rf $t $t-lines; mkdir -p $t $t-lines
seq "$from" 10 $((to - 1)) | xargs -P "$JOBS" -I{} sh -c 'end=$(({} + 10)); [ $end -le '"$to"' ] || end='"$to"'; python3 compare/wide.py '"$t"' {} $end '"${3:-}"' > '"$t"'-lines/{} 2>&1' || true
cat $t-lines/*
count() { cat $t-lines/* | grep -c "$1" || true; }
echo "== $((to - from)) networks: $(count '^same file') times the same file, $(count '^same refusal') times the same refusal, $(count '^DIFFERENT') different, $(count '^Traceback') broken off"
[ "$(cat $t-lines/* | grep -c '^same')" = $((3 * (to - from))) ]
