//! An EXECUTABLE MODEL of Dibs's Nest sync design, built to answer one question: can the
//! two-device merge story be tested without a GUI and without macOS?
//!
//! ================================  READ THIS FIRST  ================================
//! THERE IS NO SYNC CODE IN DIBS. All 21 specs in `30-capabilities/sync/` are `missing` and
//! `src-tauri/src/sync/` does not exist. This binary is therefore NOT a test of Dibs. It is a
//! test of the TEST APPROACH, run against a model written from the specs, so that the harness
//! around it can be built and measured before the feature exists. A green run proves that these
//! cases are reachable in a container. It proves nothing whatsoever about Dibs's sync, because
//! Dibs has none.
//! ===================================================================================

mod chunk;
mod crc;
mod framing;
mod fsprobe;
mod merge;
mod nest;
mod record;
mod scenario;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn arg(args: &[String], name: &str) -> Option<String> {
    let flag = format!("--{name}");
    args.iter().position(|a| a == &flag).and_then(|i| args.get(i + 1)).cloned()
}

fn arg_or(args: &[String], name: &str, default: &str) -> String {
    arg(args, name).unwrap_or_else(|| default.to_string())
}

fn nest_of(args: &[String]) -> PathBuf {
    PathBuf::from(arg_or(args, "nest", "/nest"))
}

fn usage() -> i32 {
    eprintln!(
        "dibs-sync-model <command> [--nest DIR] [...]

  provenance   --repo DIR                       what repo this ran against, fingerprinted
  device       --device ID --role a|b|c --phase N   write this device's records into its own prefix
  observe      --phase N                        read the whole Nest from a process that wrote none of it
  layout                                        print the key shapes and the writable prefix set
  chunk-probe                                   what age's 64 KiB chunk does to DIBS-M57 criterion 7
  dump                                          every segment and its stop reason
  fs rename-writer   --device ID [--delay-ms N]
  fs rename-watcher  --device ID [--seconds N] [--expect-bytes N]
  fs midwrite-writer --device ID [--pause-ms N]
  fs midwrite-reader --device ID [--seconds N]
  fs kill-writer     --device ID
  fs kill-check      --device ID [--expect-records N]
  fs case
  fs reorder         --device ID [--order 3,1,2]
  registry       --device ID --mode naive|cap|per-device [--rounds N] [--window-ms N]
  registry-check --mode naive|cap|per-device --expected N
"
    );
    2
}

fn provenance(repo: &Path) {
    println!("PROVENANCE the model ran against the repository mounted at {}", repo.display());
    let files = [
        "docs/superpowers/plans/2026-09-16-dibs-m4-sync.md",
        "docs/superpowers/specs/2026-09-14-dibs-design.md",
        "src-tauri/Cargo.toml",
    ];
    for f in files {
        let p = repo.join(f);
        match std::fs::read(&p) {
            Ok(b) => println!(
                "    {f}: {} bytes, {} lines, crc32={:#010x}",
                b.len(),
                b.iter().filter(|c| **c == b'\n').count(),
                crc::crc32(&b)
            ),
            Err(e) => println!("    {f}: UNREADABLE ({e})"),
        }
    }
    // The mount must be read-only: a harness that can write into the repo is a harness that can
    // corrupt the thing it is measuring.
    let probe = repo.join(".dibs-sync-model-write-probe");
    match std::fs::write(&probe, b"x") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            println!("    MOUNT IS WRITABLE — this harness expects :ro and the run should be rejected");
        }
        Err(e) => println!("    mount refuses writes, as required: {e}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        std::process::exit(usage());
    }
    let nest = nest_of(&args);
    let code = match args[0].as_str() {
        "provenance" => {
            provenance(Path::new(&arg_or(&args, "repo", "/repo")));
            0
        }
        "layout" => {
            let device = arg_or(&args, "device", "example-device");
            println!("log      {}", nest::log_key(&device, 42).unwrap());
            println!("snapshot {}", nest::snapshot_key(&device, 7).unwrap());
            println!("blob     {}  (the NAME IS AN HMAC in the real thing — DIBS-M61 — and this model refuses to compute one)", nest::blob_key("<opaque>"));
            println!("registry meta/devices.json.age");
            println!("temp     {}", nest::temp_name(&nest::log_key(&device, 42).unwrap(), &device));
            println!("writable prefixes, DIBS-M56 criterion 5:");
            for p in nest::writable_prefixes(&device) {
                println!(
                    "    {}{}",
                    p.prefix,
                    if p.second_writer_possible { "   <- A SECOND WRITER IS POSSIBLE HERE" } else { "" }
                );
            }
            0
        }
        "device" => {
            let device = arg_or(&args, "device", "unset");
            let role = arg_or(&args, "role", "a");
            let phase: u32 = arg_or(&args, "phase", "1").parse().unwrap_or(1);
            match scenario::device_script(&nest, &device, &role, phase) {
                Ok(()) => {
                    println!("DEVICE {device} role={role} phase={phase} wrote its own prefix only");
                    0
                }
                Err(e) => {
                    eprintln!("DEVICE {device} failed: {e}");
                    1
                }
            }
        }
        "observe" => {
            let phase: u32 = arg_or(&args, "phase", "1").parse().unwrap_or(1);
            scenario::observe(&nest, phase)
        }
        "fs" => {
            let sub = args.get(1).cloned().unwrap_or_default();
            let device = arg_or(&args, "device", "unset");
            match sub.as_str() {
                "rename-writer" => {
                    let delay: u64 = arg_or(&args, "delay-ms", "15").parse().unwrap_or(15);
                    match fsprobe::rename_writer(&nest, &device, delay) {
                        Ok(()) => 0,
                        Err(e) => {
                            eprintln!("{e}");
                            1
                        }
                    }
                }
                "rename-watcher" => {
                    let seconds: u64 = arg_or(&args, "seconds", "8").parse().unwrap_or(8);
                    let expect: u64 = arg_or(&args, "expect-bytes", "4194304").parse().unwrap_or(4 * 1024 * 1024);
                    fsprobe::rename_watcher(&nest, &device, seconds, expect)
                }
                "midwrite-writer" => {
                    let pause: u64 = arg_or(&args, "pause-ms", "1200").parse().unwrap_or(1200);
                    match fsprobe::midwrite_writer(&nest, &device, pause) {
                        Ok(()) => 0,
                        Err(e) => {
                            eprintln!("{e}");
                            1
                        }
                    }
                }
                "midwrite-reader" => {
                    let seconds: u64 = arg_or(&args, "seconds", "6").parse().unwrap_or(6);
                    fsprobe::midwrite_reader(&nest, &device, seconds)
                }
                "kill-writer" => match fsprobe::kill_writer(&nest, &device) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                },
                "kill-check" => {
                    let expect: usize = arg_or(&args, "expect-records", "0").parse().unwrap_or(0);
                    fsprobe::kill_check(&nest, &device, expect)
                }
                "case" => fsprobe::case_probe(&nest),
                "reorder" => {
                    let order: Vec<u32> = arg_or(&args, "order", "3,1,2")
                        .split(',')
                        .filter_map(|s| s.trim().parse().ok())
                        .collect();
                    fsprobe::reorder_probe(&nest, &device, &order)
                }
                _ => usage(),
            }
        }
        "registry" => {
            let device = arg_or(&args, "device", "unset");
            let mode = arg_or(&args, "mode", "naive");
            let rounds: u32 = arg_or(&args, "rounds", "8").parse().unwrap_or(8);
            let window: u64 = arg_or(&args, "window-ms", "40").parse().unwrap_or(40);
            match fsprobe::registry_race(&nest, &device, &mode, rounds, window) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "registry-check" => {
            let mode = arg_or(&args, "mode", "naive");
            let expected: usize = arg_or(&args, "expected", "0").parse().unwrap_or(0);
            fsprobe::registry_check(&nest, &mode, expected)
        }
        "chunk-probe" => {
            chunk::probe();
            0
        }
        "dump" => {
            let mut resume: BTreeMap<String, u32> = BTreeMap::new();
            let p = nest::pull(&nest, &mut resume);
            for n in &p.notes {
                println!("{n}");
            }
            println!("{} record(s) from {} segment(s)", p.records.len(), p.segments_read);
            0
        }
        _ => usage(),
    };
    std::process::exit(code);
}
