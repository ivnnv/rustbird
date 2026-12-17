#!/bin/bash
# Wasm port: load, first frame, bytes, memory, click latency (fresh headless Chrome, 1440x900, WebGPU).
SESSION=hh-wasm
OUT=/private/tmp/claude-501/s/593933442790/scratchpad/hh-wasm
. /private/tmp/claude-501/s/593933442790/scratchpad/hh-lib.sh
mkdir -p "$OUT"
before=$(chrome_mains)
ab set viewport 1440 900 >/dev/null
main=$(comm -13 <(echo "$before") <(chrome_mains) | head -1)
ab open "http://127.0.0.1:8455/gui/" >/dev/null
ab wait 4000 >/dev/null
echo "first WebGPU submit after navigation start (ms): $(ab eval 'Math.round(__rb.first)')"
echo "bytes: $(bytes)"
echo "memory idle: $(tree_mem "$main")"
ab screenshot "$OUT/loaded.png" >/dev/null
# Click positions come from loaded.png: arg 1 and 2 are x y of an unread message.
if [ -n "$1" ]; then
  ab mouse move "$1" "$2" >/dev/null; ab wait 500 >/dev/null
  ab mouse down >/dev/null; ab mouse up >/dev/null; ab wait 1500 >/dev/null
  echo "click to first redraw (ms): $(ab eval '__rb.clickLatency()')"
  ab screenshot "$OUT/clicked.png" >/dev/null
  echo "memory after click: $(tree_mem "$main")"
fi
