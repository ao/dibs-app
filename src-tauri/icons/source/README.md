# Dibs's icon source

`dibs-icon.svg` is the source of every file in `src-tauri/icons/`: the D tile the owner chose on
2026-12-07, in colour. The menu bar icon is the same mark as a template mask, drawn in code
(`src-tauri/src/tray_icon.rs`) rather than exported from here. The website uses this mark too
(`ao/ataiva.com`, the Dibs product page's logo).

To regenerate (in the gate container, `dibs-gate` from `scripts/container/Dockerfile.gate`, never on
the Mac):

```sh
rsvg-convert -w 1024 -h 1024 src-tauri/icons/source/dibs-icon.svg -o /tmp/dibs-1024.png
npx tauri icon /tmp/dibs-1024.png -o /tmp/dibs-icons
```

then copy over only the files `src-tauri/icons/` already has (the bundle lists five of them in
`tauri.conf.json`; the Square*/StoreLogo files are Windows Store sizes Tauri expects to exist).
