#!/usr/bin/env bash
# compare.sh : all comparisons with the Rust program in one go, in about a minute. Run build.sh first. It ends with exit code
# 1 if anything differs. The parts can also run alone, with more cases: assembler.sh, reader.sh, compiler.sh; wide.sh is another source of networks; faults.py shows
# where the Rust compiler itself is wrong. With `short` only the lines that are not simply `same`.
. "$(dirname "$0")/common.sh"
helpers assembler facts compiler
export READY=yes
start=$SECONDS bad=0
t=tmp/compare
mkdir -p $t
part() { # NAME, command: runs beside the others
    local name=$1 code=0 begin=$SECONDS; shift
    "$@" > "$t/$name" 2>&1 || code=$?
    echo $code > "$t/$name.code"
    echo "($((SECONDS - begin)) seconds)" >> "$t/$name"
}
# together at most 6 processes
JOBS=2 part assembler compare/assembler.sh &
JOBS=2 part reader compare/reader.sh 40 &
JOBS=2 part compiler compare/compiler.sh 160 &
wait
part faults python3 compare/faults.py tmp/faults
part odd python3 compare/odd.py tmp/odd
for name in assembler reader compiler odd faults; do
    echo "== $name"
    if [ "${1:-}" = short ] && [ $name != faults ]; then grep -v '^same ' "$t/$name" || true; else cat "$t/$name"; fi
    [ "$(cat "$t/$name.code")" = 0 ] || bad=1
done
echo "== $(cat $t/{assembler,reader,compiler,odd} | grep -c '^same ') lines the same, $(cat $t/{assembler,reader,compiler,odd} | grep -c '^stricter ') stricter, $(cat $t/{assembler,reader,compiler,odd} | grep -c 'DIFFERENT\|WRONG\|TRAP\|STOPS' || true) different, $((SECONDS - start)) seconds"
exit $bad
