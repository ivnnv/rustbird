# Rustbird in Unkernel

The unmodified Linux build of `rustbird-gui` running in [Unkernel](https://github.com/pithings/unkernel) (Linux compiled to WebAssembly, aarch64 user space emulated with a JIT), as a Wayland window on the page, drawn through guest Vulkan on the browser's WebGPU.

## Reproduce

1. Build the binary for aarch64 Debian 13 in Colima: `web-unkernel/build-linux.sh` (output `web-unkernel/out/rustbird-gui`; release with LTO off and 16 codegen units, because the workspace's fat LTO link runs out of memory in a 10 GB VM).
2. Clone Unkernel at `d972500`, apply `unkernel-rustbird-app.patch` (adds a Rustbird launcher app, a `rustbird.local` route to the page's origin and `KW.launchRustbird()`), then `pnpm install`.
3. Put the files in `web/public/rustbird/`: the binary as `rustbird-gui.bin` (the dev server answers paths without an extension with the page) and `profile.tgz` from `make-profile.py` (the wasm port's demo mail as a Maildir profile).
4. `cd web && pnpm dev`, open the page on `localhost` (the project's Wisp server accepts localhost origins), then the launcher's Tools > Rustbird or `KW.launchRustbird()` in the console.

`bench/` has the head-to-head scripts (agent-browser, headless Chrome with WebGPU, 1440x900).
