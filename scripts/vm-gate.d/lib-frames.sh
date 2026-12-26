# shellcheck shell=bash
# Frame measurements for vm-gate actions. All numbers are integers: "pm" = per mille (0..1000).
# Inputs are PNG frames written by kshot. Region = x y w h in pixels.

# fr_diff_pm <a.png> <b.png> x y w h: share of pixels that differ inside the region, per mille.
# compare prints "<count> (<fraction>)"; only the count before the decimal point is used, which is
# exact for regions under 1e6 pixels (every region here). -1 if a frame is missing or unreadable.
fr_diff_pm() {
  local g="${5}x${6}+${3}+${4}" t ae
  [ -s "$1" ] && [ -s "$2" ] || { echo -1; return 0; }
  t=$(mktemp -d) || { echo -1; return 0; }
  magick "$1" -crop "$g" +repage "$t/a.png"
  magick "$2" -crop "$g" +repage "$t/b.png"
  ae=$(magick compare -metric AE -fuzz 8% "$t/a.png" "$t/b.png" null: 2>&1)
  rm -rf "$t"
  ae=${ae%% *}; ae=${ae%%.*}
  case $ae in ''|*[!0-9]*) echo -1; return 0;; esac
  echo $(( ae * 1000 / ($5 * $6) ))
}

# fr_changed_box <a.png> <b.png> x y w h: absolute "X Y W H" of the box around the pixels that changed
# inside the region (8% fuzz, as fr_diff_pm), or nothing when no pixel changed. A popup's footprint is
# measured inside its own box, so a dark menu over a dark wallpaper is not diluted by the rest of the region.
fr_changed_box() {
  local g="${5}x${6}+${3}+${4}" t box ae
  [ -s "$1" ] && [ -s "$2" ] || return 0
  t=$(mktemp -d) || return 0
  magick "$1" -crop "$g" +repage "$t/a.png"
  magick "$2" -crop "$g" +repage "$t/b.png"
  ae=$(magick compare -metric AE -fuzz 8% "$t/a.png" "$t/b.png" null: 2>&1); ae=${ae%% *}; ae=${ae%%.*}
  if [ "${ae:-0}" -gt 0 ] 2>/dev/null; then
    box=$(magick "$t/a.png" "$t/b.png" -compose difference -composite -colorspace gray -threshold 8% -format '%@' info: 2>/dev/null)
    # WxH+X+Y, parsed by expansion (no regex): W, H, then X and Y relative to the region.
    local bw=${box%%x*} rest=${box#*x} bh bx by
    bh=${rest%%+*}; rest=${rest#*+}; bx=${rest%%+*}; by=${rest#*+}
    case "$bw$bh$bx$by" in *[!0-9]*|'') ;; *) echo "$(( $3 + bx )) $(( $4 + by )) $bw $bh";; esac
  fi
  rm -rf "$t"
}

# fr_mean_pm <png> x y w h: mean luminance inside the region, per mille.
fr_mean_pm() {
  local v
  v=$(magick "$1" -crop "${4}x${5}+${2}+${3}" +repage -colorspace gray -format '%[fx:mean*1000]' info:)
  v=${v%.*}
  echo "${v:-0}"
}

# fr_bbox_changed <a.png> <b.png>: bounding box "WxH+X+Y" of pixels that changed (empty if none).
fr_bbox_changed() {
  magick "$1" "$2" -compose difference -composite -colorspace gray -threshold 8% -format '%@' info: 2>/dev/null
}

# Result lines the host collects: "PASS|FAIL|INFO <name> <detail>".
fr_result() { echo "$1 $2 $3" >> "$KAB_OUT/checks.txt"; echo "$1 $2 $3"; }
