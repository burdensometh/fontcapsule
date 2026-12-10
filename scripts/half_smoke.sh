#!/bin/sh
# End-to-end check for half-design-unit component translations (E04).
# Builds the paired mirror scenario from the task description, packs it, reopens
# the package, checks the pinned coordinates through expand/preview/recipe and
# confirms an integer-only baseline package keeps its geometry.
set -eu
bin="${1:-target/debug/fontcapsule}"
case "$bin" in
  /*) ;;
  *) bin="$PWD/$bin" ;;
esac
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT

cat > "$d/pair.fcr" <<'EOF'
units 1000
outline 1
M 1 0
L 4 0
L 4 2
L 1 2
Z
end
compound 10
part 1 500 1000 0.5 0
end
compound 11
part 1 -500 1000 -0.5 0
end
compound 20
part 10 1000 1000 0 0
part 11 1000 1000 0 0
end
compound 30
part 20 2000 1000 0 0
end
compound 40
part 20 -1000 1000 0 0
end
EOF

"$bin" pack "$d/pair.fcr" "$d/pair.fcp" --strict
"$bin" expand "$d/pair.fcp" 20 > "$d/pair.exp"
grep -F 'M	1	0' "$d/pair.exp"
grep -F 'M	-1	0' "$d/pair.exp"
"$bin" expand "$d/pair.fcp" 30 > "$d/big.exp"
grep -F 'M	2	0' "$d/big.exp"
grep -F 'M	-2	0' "$d/big.exp"
"$bin" expand "$d/pair.fcp" 40 > "$d/mirror.exp"
grep -F 'M	-1	0' "$d/mirror.exp"
grep -F 'M	1	0' "$d/mirror.exp"

# Recipe export keeps the half tokens; repacking is byte canonical.
"$bin" recipe "$d/pair.fcp" "$d/round.fcr"
grep -F 'part 1 500 1000 0.5 0' "$d/round.fcr"
grep -F 'part 1 -500 1000 -0.5 0' "$d/round.fcr"
"$bin" pack "$d/round.fcr" "$d/round.fcp"
cmp "$d/pair.fcp" "$d/round.fcp"

# Save -> reopen -> preview is identical and carries the resolved coordinates.
"$bin" preview "$d/pair.fcp" 20 "$d/a.svg"
"$bin" preview "$d/round.fcp" 20 "$d/b.svg"
cmp "$d/a.svg" "$d/b.svg"
grep -F 'M1 0 L3 0 L3 2 L1 2 Z M-1 0 L-3 0 L-3 2 L-1 2 Z' "$d/a.svg"

# Existing integer-translation packages must reopen with unchanged geometry.
"$bin" expand "$root/testdata/legacy-integer.fcp" 30 > "$d/legacy.exp"
grep -F 'M	8	9' "$d/legacy.exp"
grep -F 'L	0	16' "$d/legacy.exp"
"$bin" recipe "$root/testdata/legacy-integer.fcp" "$d/legacy.fcr"
"$bin" pack "$d/legacy.fcr" "$d/legacy-repack.fcp"
cmp "$root/testdata/legacy-integer.fcp" "$d/legacy-repack.fcp"

printf '%s\n' 'half translation scenario complete'
