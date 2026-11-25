#!/bin/sh
set -eu
bin="${1:-target/debug/fontcapsule}"
case "$bin" in
  /*) ;;
  *) bin="$PWD/$bin" ;;
esac
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
"$bin" pack testdata/specimen.fcr "$d/a.fcp" --strict
"$bin" recipe "$d/a.fcp" "$d/a.fcr"
"$bin" pack "$d/a.fcr" "$d/b.fcp"
cmp "$d/a.fcp" "$d/b.fcp"
"$bin" audit "$d/a.fcp" --details > "$d/report"
grep -F 'healthy=4' "$d/report"
grep -F 'empty=1' "$d/report"
grep -F 'area60=7200' "$d/report"
"$bin" preview "$d/a.fcp" 30 "$d/one.svg"
"$bin" preview "$d/b.fcp" 30 "$d/two.svg"
cmp "$d/one.svg" "$d/two.svg"
grep -F 'M8 9 L0 16 Q-3 -3' "$d/one.svg"
"$bin" slice "$d/a.fcp" "$d/slice.fcp" --ids 30
"$bin" compare "$d/a.fcp" "$d/slice.fcp" --ids 30
"$bin" sheet "$d/a.fcp" "$d/sheet.svg" --range 5:20 --columns 2
grep -F 'id="g7" data-status="empty"' "$d/sheet.svg"

if "$bin" preview "$d/a.fcp" 30 "$d/limited.svg" --commands 3; then
  echo 'expected preview command limit' >&2
  exit 1
else
  [ "$?" = 2 ]
fi
test ! -e "$d/limited.svg"
printf '%s\n' 'public controls complete'
