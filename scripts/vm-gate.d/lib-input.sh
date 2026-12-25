# shellcheck shell=bash
# Input and capture helpers for vm-gate actions. vm-gate exports: KAB_QMP KAB_MARKERS KAB_SHOTS
# KAB_OUT KAB_W1 KAB_H1 KAB_W2 KAB_H2 KAB_SCALE. Pointer = usb-tablet (absolute, device tab0/tab1).
# QMP input-send-event with "head" fails ("not bound to a QemuConsole"), so events omit it.

kq() { { printf '%s\n' '{"execute":"qmp_capabilities"}' "$1"; } | socat -t 1 - "UNIX-CONNECT:$KAB_QMP" 2>/dev/null | tail -1; }

# Block (inotify via tail -F, no poll loop) until a marker line matches, or time out.
kwait_marker() { timeout "${2:-400}" tail -n +1 -F "$KAB_MARKERS" 2>/dev/null | grep -q -m1 "$1"; }

# kpause <seconds>: a bounded wait without a sleep loop.
kpause() { timeout "$1" tail -f /dev/null >/dev/null 2>&1; return 0; }

# Screendump both heads to $KAB_SHOTS and PNG to $KAB_OUT/<name>-head{0,1}.png
kshot() {
  kq '{"execute":"screendump","arguments":{"filename":"'"$KAB_SHOTS/$1-0.ppm"'","device":"gpu0","head":0}}' >/dev/null
  kq '{"execute":"screendump","arguments":{"filename":"'"$KAB_SHOTS/$1-1.ppm"'","device":"gpu0","head":1}}' >/dev/null
  magick "$KAB_SHOTS/$1-0.ppm" "$KAB_OUT/$1-head0.png"
  magick "$KAB_SHOTS/$1-1.ppm" "$KAB_OUT/$1-head1.png"
  echo "shot $1"
}

# kmove <head 0|1> <x> <y>: absolute move to pixel (x,y) of head. The compositor spreads 0..32767
# over the whole layout (head 0 left, head 1 right, both at the same scale).
kmove() {
  local h=$1 x=$2 y=$3 off=0
  if [ "$h" != 0 ]; then off=$KAB_W1; fi
  local h_=$(( KAB_H1 > KAB_H2 ? KAB_H1 : KAB_H2 ))
  local vx=$(( (off + x) * 32767 / (KAB_W1 + KAB_W2 - 1) )) vy=$(( y * 32767 / (h_ - 1) ))
  kq '{"execute":"input-send-event","arguments":{"events":[{"type":"abs","data":{"axis":"x","value":'"$vx"'}},{"type":"abs","data":{"axis":"y","value":'"$vy"'}}]}}' >/dev/null
  echo "move h$h ($x,$y) abs($vx,$vy)"
}

# kbtn <down|up> [left|right]
kbtn() {
  kq '{"execute":"input-send-event","arguments":{"events":[{"type":"btn","data":{"down":'"$1"',"button":"'"${2:-left}"'"}}]}}' >/dev/null
}

# kkey <qcode> : one key tap through the virtio keyboard (e.g. esc).
kkey() {
  kq '{"execute":"input-send-event","arguments":{"events":[{"type":"key","data":{"down":true,"key":{"type":"qcode","data":"'"$1"'"}}}]}}' >/dev/null
  kpause 0.1
  kq '{"execute":"input-send-event","arguments":{"events":[{"type":"key","data":{"down":false,"key":{"type":"qcode","data":"'"$1"'"}}}]}}' >/dev/null
}

# kpress <head> <x> <y> [hold seconds, default 0.3] [left|right]
# Moves, lets the pointer settle for KAB_SETTLE seconds (default 1), then holds the button.
kpress() {
  kmove "$1" "$2" "$3"
  kpause "${KAB_SETTLE:-1}"
  kbtn true "${5:-left}"
  kpause "${4:-0.3}"
  kbtn false "${5:-left}"
  echo "press h$1 ($2,$3) hold=${4:-0.3} ${5:-left}"
}
