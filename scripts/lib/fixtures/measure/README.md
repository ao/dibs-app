# Recorded output for `measure-report.test.mjs`

- `footprint.json`: `footprint -j footprint.json -p <pid> -p <pid> -p <pid>` on macOS 26.7.1, over three processes of
  the recorder's own (a parent and two shells), so the shape — `processes`, `shared`, `total footprint` — is the
  tool's own. The pids and names were then replaced with `4242 Dibs` (the executable's name from 0.5.0) and two `com.apple.WebKit.WebContent`s, `501`
  and `505` — the app has two web views, so two processes share that name — to match the `ps` files; every number is
  as recorded.
- `ps-*.txt`: the shape of `ps -axo pid=,uid=,comm=`, written by hand around one launch: uid 510 is the spare
  account, 511 another one. 501–505 are the app's WebKit processes; 777 appeared during the run and outlived the
  quit (a Safari tab); 888 is another account's.
- `marks.jsonl`, `probe.jsonl`: the line formats of `src-tauri/src/measure.rs` and `scripts/probes/measure-keys.swift`,
  for one launch whose T0 (the `open`) was 1762264000000.
