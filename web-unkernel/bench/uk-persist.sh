#!/bin/bash
# Star the open message, show the guest Maildir, sync the disk, reload, relaunch (warm), check the flags survived.
SESSION=uk-rustbird
OUT=/private/tmp/claude-501/s/593933442790/scratchpad/hh-vm
. /private/tmp/claude-501/s/593933442790/scratchpad/hh-lib.sh
maildir() { ab eval '(async () => { const r = await KW.vm.exec("sh", ["-c", "ls ~user/.rustbird/Mail/Inbox/new ~user/.rustbird/Mail/Inbox/cur 2>&1 || ls /home/user/.rustbird/Mail/Inbox/*"]); return (r.stdout ?? r.output ?? JSON.stringify(r)).toString(); })()'; }
ab mouse move 1033 243 >/dev/null; ab mouse down >/dev/null; ab mouse up >/dev/null; ab wait 1500 >/dev/null
ab screenshot "$OUT/starred.png" >/dev/null
echo "maildir before reload:"; maildir
ab eval '(async () => { await KW.sync?.(); await KW.vm.sync?.(); return "synced"; })()'
ab open "http://localhost:8081/?desktop=unkernel" >/dev/null
for i in $(seq 1 60); do ab eval 'window.KW?.windows?.text?.(0) || ""' | grep -q "Booted in" && break; sleep 1; done
echo "boot: $(ab eval '(KW.windows.text(0).match(/Booted in [^\\n]*/) || [""])[0]')"
echo "maildir after reload:"; maildir
ab eval 'KW.launchRustbird(); window.__launchAt = performance.now(); "launched"'
for i in $(seq 1 60); do
  s=$(ab eval 'JSON.stringify({ t: Math.round(performance.now() - __launchAt), wl: (KW.wayland?.windows?.() || []).length, first: __rb.first === null ? null : Math.round(__rb.first - __launchAt) })')
  echo "$s"; echo "$s" | grep -q 'wl\\":[1-9]' && break; sleep 1
done
ab wait 3000 >/dev/null
ab screenshot "$OUT/after-reload.png" >/dev/null
