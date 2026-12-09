#!/usr/bin/env bash
# Gate tests for scripts/perf/matched-latency. Runs only --validate-only and
# --aggregate-only on copies: no harness, no Xvfb, no display, no cargo.
#
# Fixture base: scripts/perf/fixtures/matched-latency/pair-03-C1-good, derived from
# docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1. Its environment.txt
# header lists the synthetic edits (the source predates the new gates). Each failure
# case below mutates one property of that base and expects exactly one reason=<gate>.
set -Eeuo pipefail

HERE="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd -P)"
ML="$HERE/matched-latency"
FIX="$HERE/fixtures/matched-latency/pair-03-C1-good"
RAW="$HERE/../../docs/perf-loop/evidence/matched-latency-0232-0233/pair-03-C1"
T="$(mktemp -d "${TMPDIR:-/tmp}/matched-latency-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT

BASE="$T/base"; CAND="$T/cand"
mkdir -p "$BASE" "$CAND" "$T/runs"
printf 'base wayland stand-in\n' >"$BASE/flamewm-wayland"
printf 'base desktop stand-in\n' >"$BASE/flamewm-desktop"
printf 'cand wayland stand-in\n' >"$CAND/flamewm-wayland"
printf 'cand desktop stand-in\n' >"$CAND/flamewm-desktop"
printf 'xtest helper stand-in\n' >"$T/xinject_drag"
chmod +x "$BASE/flamewm-wayland" "$BASE/flamewm-desktop" \
  "$CAND/flamewm-wayland" "$CAND/flamewm-desktop" "$T/xinject_drag"
export XTEST_BIN="$T/xinject_drag"

sha() { sha256sum "$1" | cut -d' ' -f1; }

# mkrun NAME BINDIR [FIXTURE]: copy the fixture and point its binary lines at BINDIR.
mkrun() {
  local d="$T/runs/$1" bin="$2" src="${3:-$FIX}"
  mkdir -p "$d"
  cp -r "$src"/. "$d"/
  sed -i \
    -e "s|^compositor=[^ ]* sha256=.*|compositor=$bin/flamewm-wayland sha256=$(sha "$bin/flamewm-wayland")|" \
    -e "s|^candidate_desktop=[^ ]* present=yes sha256=.*|candidate_desktop=$bin/flamewm-desktop present=yes sha256=$(sha "$bin/flamewm-desktop")|" \
    -e "s|^xtest_helper=[^ ]* sha256=.*|xtest_helper=$XTEST_BIN sha256=$(sha "$XTEST_BIN")|" \
    "$d/environment.txt"
  printf '%s\n' "$d"
}

pass=0; failed=0
# check NAME WANT LABEL DIR: WANT is "ok" or the exact reason=<gate> expected (rc 1).
check() {
  local name="$1" want="$2" label="$3" dir="$4" out rc verdict
  if out=$("$ML" --base "$BASE" --cand "$CAND" --validate-only "$dir" "$label" 2>&1); then rc=0; else rc=$?; fi
  if [[ $want == ok ]]; then
    if (( rc == 0 )) && [[ $out == *"bracket=ok"* ]]; then verdict=PASS; else verdict=FAIL; fi
  else
    if (( rc == 1 )) && [[ $out == "reason=$want" ]]; then verdict=PASS; else verdict=FAIL; fi
  fi
  if [[ $verdict == PASS ]]; then pass=$((pass + 1)); else failed=$((failed + 1)); fi
  printf '%s %-16s want=%-22s rc=%d out=%s\n' "$verdict" "$name" "$want" "$rc" "$out"
}

d=$(mkrun good "$CAND")
check good ok C1 "$d"

d=$(mkrun no-phase-base "$BASE")
sed -i '/^PHASE_LATENCY:/,/^MEMORY_TOP:/{/^MEMORY_TOP:/!d}' "$d/profiles/flamewm-wayland.profile.log"
check no-phase-base phase-counts-zero B1 "$d"

d=$(mkrun xtest-rc-1 "$CAND")
sed -i 's/^xtest_rc=0$/xtest_rc=1/' "$d/environment.txt"
check xtest-rc-1 xtest-rc-nonzero C1 "$d"

d=$(mkrun sha-mismatch "$CAND")
sed -i 's/^\(compositor=[^ ]*\) sha256=[0-9a-f]*$/\1 sha256=0000000000000000000000000000000000000000000000000000000000000000/' "$d/environment.txt"
check sha-mismatch sha-mismatch-compositor C1 "$d"

d=$(mkrun bracket-shift-450 "$CAND")
sed -i 's/sample_start_epoch_ms=1796829658146 sample_end_epoch_ms=1796829659359/sample_start_epoch_ms=1796829658596 sample_end_epoch_ms=1796829659809/' "$d/environment.txt"
check bracket-shift-450 bracket-not-contained C1 "$d"

d=$(mkrun dirty-tree "$CAND")
sed -i 's/^dirty_commit=0 /dirty_commit=3 /' "$d/environment.txt"
check dirty-tree dirty-tree C1 "$d"

d=$(mkrun zero-motion "$CAND")
sed -i 's/motion_events_s=[1-9][0-9]*/motion_events_s=0/' "$d/compositor.log"
check zero-motion compositor-motion-low C1 "$d"

d=$(mkrun tick-gap "$CAND")
awk -F'[= ]+' 'BEGIN { OFS = " " } /^tick=/ { if ($2 >= 6) $4 += 1500; print "tick=" $2, "epoch_ms=" $4; next } { print }' \
  "$d/tick-epochs.txt" >"$d/tick.new" && mv "$d/tick.new" "$d/tick-epochs.txt"
check tick-gap tick-spacing C1 "$d"

# The unmodified pair-03-C1 evidence (copied, never edited) must not pass the new gates.
d="$T/runs/raw-pair-03-C1"
mkdir -p "$d"; cp -r "$RAW"/. "$d"/
check raw-pair-03-C1 xtest-rc-missing C1 "$d"

# Aggregate: a baseline whose phase probes have fewer than 30 samples is valid but
# its phase p99 is NA, so the pair's phase delta is NA (no delta against zero).
lc=$(mkrun lowcount-base "$BASE")
sed -i -e '/^ input_dispatch count=/s/count=120/count=20/' \
  -e '/^ dispatch_scene count=/s/count=61/count=20/' \
  -e '/^ scene_flip count=/s/count=61/count=20/' "$lc/profiles/flamewm-wayland.profile.log"
check lowcount-base ok B1 "$lc"
gb=$(mkrun good-base "$BASE"); check good-base ok B2 "$gb"
gc1=$(mkrun good-c1 "$CAND"); check good-c1 ok C1 "$gc1"
gc2=$(mkrun good-c2 "$CAND"); check good-c2 ok C2 "$gc2"

AGG="$T/agg"; mkdir -p "$AGG"
cp -r "$lc" "$AGG/pair-01-B1"; cp -r "$gb" "$AGG/pair-01-B2"
cp -r "$gc1" "$AGG/pair-01-C1"; cp -r "$gc2" "$AGG/pair-01-C2"
"$ML" --base "$BASE" --cand "$CAND" --pairs 1 --out "$AGG" --aggregate-only >"$T/agg.out" 2>&1
phase_delta=$(awk -F'\t' 'NR == 2 { print $7 }' "$AGG/pairs.tsv")
present_delta=$(awk -F'\t' 'NR == 2 { print $4 }' "$AGG/pairs.tsv")
if [[ $phase_delta == NA && $present_delta != NA ]]; then verdict=PASS; pass=$((pass + 1)); else verdict=FAIL; failed=$((failed + 1)); fi
printf '%s %-16s phase_delta=%s present_delta=%s (expect NA, numeric)\n' "$verdict" aggregate-na "$phase_delta" "$present_delta"
if grep -q '^VERDICT: PHASE-UNAVAILABLE' "$AGG/summary.md"; then verdict=PASS; pass=$((pass + 1)); else verdict=FAIL; failed=$((failed + 1)); fi
printf '%s %-16s summary carries VERDICT: PHASE-UNAVAILABLE\n' "$verdict" aggregate-verdict

# build-input-helper fixtures: a stale prebuilt binary (old inject strings, newer mtime than
# the source) must be rebuilt, and a binary carrying the epoch strings must be reused. A
# stub cc stands in for the real compiler, so no X11 libraries are needed.
BIH="$T/bih"; mkdir -p "$BIH/.build" "$T/bin"
cat >"$T/bin/cc" <<'STUB'
#!/usr/bin/env bash
echo call >>"$CC_CALLS"
out=; while (( $# )); do [[ $1 == -o ]] && out=$2; shift; done
printf 'inject_start_ms=%%ld inject_end_ms=%%ld inject_start_epoch_ms=%%ld inject_end_epoch_ms=%%ld\n' >"$out"
chmod +x "$out"
STUB
chmod +x "$T/bin/cc"
export CC_CALLS="$T/cc.calls"
cp "$HERE/build-input-helper" "$HERE/xinject_drag.c" "$BIH/"
chmod +x "$BIH/build-input-helper"
touch -d '-1 min' "$BIH/xinject_drag.c"
printf 'inject_start_ms=%%ld inject_end_ms=%%ld\n' >"$BIH/.build/xinject_drag"
chmod +x "$BIH/.build/xinject_drag"
touch -d '+1 min' "$BIH/.build/xinject_drag"
: >"$CC_CALLS"
bih_rc=0; PATH="$T/bin:$PATH" "$BIH/build-input-helper" >/dev/null 2>&1 || bih_rc=$?
bih_calls=$(wc -l <"$CC_CALLS")
if (( bih_rc == 0 )) && (( bih_calls == 1 )) && grep -a -q 'inject_start_epoch_ms=%ld' "$BIH/.build/xinject_drag"; then
  verdict=PASS; pass=$((pass + 1))
else verdict=FAIL; failed=$((failed + 1)); fi
printf '%s %-16s stale prebuilt rebuilt (rc=%d cc_calls=%d)\n' "$verdict" build-input-stale "$bih_rc" "$bih_calls"

: >"$CC_CALLS"
bih_rc=0; PATH="$T/bin:$PATH" "$BIH/build-input-helper" >/dev/null 2>&1 || bih_rc=$?
bih_calls=$(wc -l <"$CC_CALLS")
if (( bih_rc == 0 )) && (( bih_calls == 0 )); then verdict=PASS; pass=$((pass + 1))
else verdict=FAIL; failed=$((failed + 1)); fi
printf '%s %-16s current prebuilt reused (rc=%d cc_calls=%d)\n' "$verdict" build-input-fresh "$bih_rc" "$bih_calls"

echo "matched-latency gate tests: $pass passed, $failed failed"
(( failed == 0 ))
