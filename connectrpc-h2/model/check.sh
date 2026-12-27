#!/usr/bin/env bash
# Model-check the connectrpc-h2 design with TLC.
#
# Each model must pass as designed AND fail, on the named property, once a
# known bug is switched on. The second half shows the properties have teeth.
#
# Usage: TLA2TOOLS=/path/to/tla2tools.jar connectrpc-h2/model/check.sh
set -euo pipefail
: "${TLA2TOOLS:?set TLA2TOOLS to the path of tla2tools.jar}"
jar=$(realpath "$TLA2TOOLS")
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
labels=()

# run <label> <module> <expected: pass | property name> <constants> <invariants> <temporal>
run() {
  local label=$1 module=$2 expected=$3 dir="$tmp/$1" status=0 found
  mkdir "$dir"
  cp "$module.tla" "$dir/"
  {
    echo "SPECIFICATION Spec"
    echo "CONSTANTS"
    tr ';' '\n' <<<"$4"
    printf 'INVARIANT %s\n' TypeOK $5
    printf 'PROPERTY %s\n' $6
  } >"$dir/$module.cfg"
  (cd "$dir" && java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers 2 \
    -config "$module.cfg" "$module.tla") >"$dir/log" 2>&1 || status=$?

  if [[ $status -eq 0 ]]; then
    found=pass
  else
    # TLC names a broken invariant. It does not always name a broken temporal
    # property, so those runs are given exactly one and report it here.
    found=$(sed -n 's/^Error: Invariant \(.*\) is violated.*/\1/p' "$dir/log" | head -1)
    if [[ -z $found ]] && grep -q 'emporal propert.* violated' "$dir/log"; then found=$6; fi
  fi
  if [[ $found == "$expected" ]]; then
    printf 'ok    %-28s %-24s %s\n' "$label" "$expected" \
      "$(grep -o '[0-9,]* distinct states found' "$dir/log" | tail -1)"
  else
    printf 'FAIL  %-28s expected %s, got %s\n' "$label" "$expected" "${found:-error}"
    tail -40 "$dir/log"
    return 1
  fi
}

# Starts `run` in the background, two at a time. Results are printed in order.
check() {
  labels+=("$1")
  while (($(jobs -rp | wc -l) >= 2)); do wait -n || true; done
  (run "$@" && touch "$tmp/$1.ok") >"$tmp/$1.out" 2>&1 &
}

cell="CleanEndIsComplete NoLostWakeup"
check recv-cell RecvCell pass 'NData=3;Bug="none"' "$cell" ReaderFinishes
check recv-cell-split-terminal RecvCell CleanEndIsComplete \
  'NData=1;Bug="split-terminal"' "$cell" ReaderFinishes
check recv-cell-split-park RecvCell NoLostWakeup \
  'NData=1;Bug="split-park"' "$cell" ReaderFinishes
check recv-cell-split-park-hangs RecvCell ReaderFinishes \
  'NData=1;Bug="split-park"' "" ReaderFinishes

list="AtMostOneEntry NoStrandedWork"
two="Streams={s1,s2};MaxWork=2"
check ready-list ReadyList pass "$two;Bug=\"none\"" "$list" \
  "WorkIsTaken CancelIsActedOn"
check ready-list-clear-early ReadyList AtMostOneEntry \
  "$two;Bug=\"clear-early\"" "$list" WorkIsTaken
check ready-list-clear-late ReadyList NoStrandedWork \
  "$two;Bug=\"clear-late\"" "$list" WorkIsTaken
check ready-list-arm-late ReadyList NoStrandedWork \
  "$two;Bug=\"arm-late\"" "$list" WorkIsTaken
check ready-list-lost-work ReadyList WorkIsTaken \
  "$two;Bug=\"clear-late\"" "" WorkIsTaken
check ready-list-lost-cancel ReadyList CancelIsActedOn \
  "$two;Bug=\"clear-late\"" "" CancelIsActedOn

flow="ConnCreditConserved StreamCreditConserved UnreadIsBounded NeverRefused"
size="Slow=slow;Fast=fast;Units=3;ConnInit=2;StreamInit=2"
check flow-control-shrink FlowControl pass \
  "$size;NewInit=1;Bug=\"none\"" "$flow" FastFinishes
check flow-control-grow FlowControl pass \
  "$size;NewInit=3;Bug=\"none\"" "$flow" FastFinishes
check flow-control-leak FlowControl ConnCreditConserved \
  "$size;NewInit=1;Bug=\"leak-on-cancel\"" "$flow" FastFinishes
check flow-control-drop-credit FlowControl StreamCreditConserved \
  "$size;NewInit=1;Bug=\"drop-stream-credit\"" "$flow" FastFinishes
check flow-control-ignore-window FlowControl UnreadIsBounded \
  "$size;NewInit=2;Bug=\"ignore-stream-window\"" UnreadIsBounded FastFinishes
check flow-control-resize-early FlowControl NeverRefused \
  "$size;NewInit=1;Bug=\"resize-early\"" "$flow" FastFinishes
check flow-control-reject-empty FlowControl NeverRefused \
  "$size;NewInit=1;Bug=\"reject-empty\"" "$flow" FastFinishes
check flow-control-slow-reader FlowControl FastFinishes \
  "$size;NewInit=2;Bug=\"credit-on-read\"" "$flow" FastFinishes

wait
failures=0
for label in "${labels[@]}"; do
  cat "$tmp/$label.out"
  [[ -f $tmp/$label.ok ]] || failures=$((failures + 1))
done
if ((failures)); then
  echo "$failures model check(s) did not give the expected result" >&2
  exit 1
fi
