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

# Canonical publication and semantic comparison: start-point rotation and
# collinear same-direction splitting are representation-only differences.
cat > "$d/canon-a.fcr" <<'EOF'
units 1000
outline 5
M 0 0
L 10 0
L 10 12
L 0 12
Z
end
EOF
cat > "$d/canon-b.fcr" <<'EOF'
units 1000
outline 5
M 10 0
L 10 12
L 0 12
L 0 0
L 5 0
L 10 0
Z
end
EOF
cat > "$d/canon-rev.fcr" <<'EOF'
units 1000
outline 5
M 0 0
L 0 12
L 10 12
L 10 0
Z
end
EOF
"$bin" pack "$d/canon-a.fcr" "$d/canon-a.fcp"
"$bin" pack "$d/canon-b.fcr" "$d/canon-b.fcp"
if "$bin" compare "$d/canon-a.fcp" "$d/canon-b.fcp" --ids 5 > "$d/exact.txt"; then
  echo 'expected exact compare to report the moved start' >&2
  exit 1
fi
grep -F 'contour_1_move' "$d/exact.txt"
"$bin" pack --canonical "$d/canon-a.fcr" "$d/canon-ca.fcp"
"$bin" pack --canonical "$d/canon-b.fcr" "$d/canon-cb.fcp"
cmp "$d/canon-ca.fcp" "$d/canon-cb.fcp"
"$bin" canonical "$d/canon-b.fcp" "$d/canon-cmd.fcp"
cmp "$d/canon-cmd.fcp" "$d/canon-cb.fcp"
"$bin" compare "$d/canon-a.fcp" "$d/canon-b.fcp" --ids 5 --canonical > "$d/semantic.txt"
grep -F "compare	5	equal" "$d/semantic.txt"
"$bin" pack "$d/canon-rev.fcr" "$d/canon-rev.fcp"
if "$bin" compare "$d/canon-a.fcp" "$d/canon-rev.fcp" --ids 5 --canonical > "$d/rev.txt"; then
  echo 'expected canonical compare to flag reversed traversal' >&2
  exit 1
fi
grep -F 'contour_1_orientation' "$d/rev.txt"

if "$bin" preview "$d/a.fcp" 30 "$d/limited.svg" --commands 3; then
  echo 'expected preview command limit' >&2
  exit 1
else
  [ "$?" = 2 ]
fi
test ! -e "$d/limited.svg"
printf '%s\n' 'public controls complete'
