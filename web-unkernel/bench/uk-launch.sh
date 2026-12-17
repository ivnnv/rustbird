#!/bin/bash
# Boot Unkernel Debian (page at localhost:8081), launch the Rustbird app, poll until its Wayland window maps.
SESSION=${SESSION:-uk-rustbird}
OUT=/private/tmp/claude-501/s/593933442790/scratchpad/hh-vm
. /private/tmp/claude-501/s/593933442790/scratchpad/hh-lib.sh
mkdir -p "$OUT"
before=$(chrome_mains)
ab set viewport 1440 900 >/dev/null
main=$(comm -13 <(echo "$before") <(chrome_mains) | head -1)
echo "chrome main: ${main:-reused}"
[ -n "$HAR" ] && ab network har start >/dev/null
ab open "http://localhost:8081/?desktop=unkernel" >/dev/null
for i in $(seq 1 60); do
  t=$(ab eval 'window.KW?.windows?.text?.(0) || ""')
  echo "$t" | grep -q "Booted in" && break
  sleep 1
done
echo "boot: $(ab eval '(KW.windows.text(0).match(/Booted in [^\\n]*/) || [""])[0]')"
echo "boot done at (ms since navigation): $(ab eval 'Math.round(performance.now())')"
ab eval 'KW.launchRustbird(); window.__launchAt = performance.now(); "launched"'
for i in $(seq 1 ${POLLS:-200}); do
  s=$(ab eval 'JSON.stringify({ t: Math.round(performance.now() - __launchAt), wl: (KW.wayland?.windows?.() || []).map(w => w.title || w.appId || w.id), n: __rb?.n, log: (() => { const w = KW.windows.list().find(w => w.name === "rustbird"); return w ? KW.windows.text(w.n).split("\n").filter(Boolean).slice(-2).join(" | ") : ""; })() })')
  echo "$s"
  echo "$s" | grep -qiE 'wl\\?":\[\\?"[^]]' && break
  sleep 3
done
echo "first WebGPU submit (ms since navigation): $(ab eval 'Math.round(__rb.first)')"
ab wait 3000 >/dev/null
ab screenshot "$OUT/launched.png" >/dev/null
[ -n "$main" ] && echo "memory: $(tree_mem "$main")"
echo "bytes: $(bytes)"
[ -n "$HAR" ] && ab network har stop "$HAR" >/dev/null && echo "har: $HAR"
