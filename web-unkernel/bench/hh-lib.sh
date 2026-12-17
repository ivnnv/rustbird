#!/bin/bash
# Shared helpers for the head-to-head runs. Source with SESSION and OUT set.
PROBE=/private/tmp/claude-501/s/593933442790/scratchpad/rb-probe.js
ab() { timeout 90 agent-browser --session "$SESSION" --webgpu --init-script "$PROBE" "$@"; }
chrome_mains() { pgrep -f "Google Chrome for Testing --remote-debugging-port" | sort; }
now() { python3 -c 'import time; print(time.time())'; }
# Sum RSS (MiB) of a Chrome main process tree, by process type.
tree_mem() {
  local main=$1
  ps -axo pid,ppid,rss,command | awk -v m="$main" '
    $1==m || $2==m { t="browser"; if ($0 ~ /type=renderer/) t="renderer"; else if ($0 ~ /type=gpu-process/) t="gpu"; else if ($0 ~ /type=utility/) t="utility"; s[t]+=$3; all+=$3 }
    END { printf "total %d MiB (renderer %d, gpu %d, utility %d, browser %d)\n", all/1024, s["renderer"]/1024, s["gpu"]/1024, s["utility"]/1024, s["browser"]/1024 }'
}
bytes() { ab eval 'JSON.stringify({ transfer: performance.getEntriesByType("resource").reduce((s, e) => s + (e.transferSize || 0), 0) + performance.getEntriesByType("navigation").reduce((s, e) => s + (e.transferSize || 0), 0), decoded: performance.getEntriesByType("resource").reduce((s, e) => s + (e.decodedBodySize || 0), 0), files: performance.getEntriesByType("resource").length })'; }
