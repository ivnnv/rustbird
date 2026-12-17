#!/bin/bash
# Click test in the running Unkernel session: idle submit rate, click on an unread message, latency, flag it.
SESSION=uk-rustbird
OUT=/private/tmp/claude-501/s/593933442790/scratchpad/hh-vm
. /private/tmp/claude-501/s/593933442790/scratchpad/hh-lib.sh
a=$(ab eval '__rb.n'); sleep 3; b=$(ab eval '__rb.n'); echo "idle submits in 3 s: $((b - a))"
ab mouse move 615 375 >/dev/null; ab wait 800 >/dev/null
ab mouse down >/dev/null; ab mouse up >/dev/null; ab wait 3000 >/dev/null
echo "click to first redraw (ms): $(ab eval '__rb.clickLatency()')"
ab eval 'JSON.stringify(__rb.subs.filter(t => t > __rb.downs[__rb.downs.length - 1]).slice(0, 8).map(t => Math.round(t - __rb.downs[__rb.downs.length - 1])))'
ab screenshot "$OUT/clicked.png" >/dev/null
