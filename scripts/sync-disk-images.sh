#!/usr/bin/env bash
# scripts/sync-disk-images.sh DIR — the sync folder's publish ladder and two Macs' sync on real
# filesystems (providers.md §1d, R9–R13): one 64 MB disk image each of APFS, HFS+, FAT32 and exFAT,
# made in DIR, mounted there without showing in Finder, used by
# `tests/sync_disk_images.rs`, then detached and deleted — whether the run passes or fails.
#
# macOS only (hdiutil). Builds through scripts/target-budget.sh, the one way a Mac build may run.
# DIR must not be under /tmp (the permission layer will not let a later step delete it); a stream
# uses a scratch folder of its own: `scripts/sync-disk-images.sh ~/dibs-scratch/images`.
#
# Each line it prints is `volume: fs=… method=… links=… mtime_lost_ns=… mode=… sidecars=…`, and each
# volume must choose the publish method the research's measurements predict:
#   APFS, HFS+, FAT32: ExclusiveRename (renamex_np RENAME_EXCL works there)
#   exFAT:             CheckThenRename  (neither RENAME_EXCL nor link(2): ENOTSUP)
set -euo pipefail
[ "$(uname)" = Darwin ] || { echo "macOS only" >&2; exit 2; }
[ $# -eq 1 ] || { sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
cd "$(dirname "$0")/.."
mkdir -p "$1"
dir="$(cd "$1" && pwd)"
case "$dir" in /tmp/*|/private/tmp/*) echo "not under /tmp: $dir" >&2; exit 2 ;; esac

volumes=("APFS:apfs:ExclusiveRename" "HFS+:hfs:ExclusiveRename" "MS-DOS FAT32:fat32:ExclusiveRename" "ExFAT:exfat:CheckThenRename")
mounted=()
cleanup() {
  for m in "${mounted[@]:-}"; do [ -n "$m" ] && hdiutil detach -quiet -force "$m" 2>/dev/null || true; done
  rm -f "$dir"/dibs-*.dmg
  rmdir "$dir"/mnt-* 2>/dev/null || true
}
trap cleanup EXIT

# Built once; each volume then runs the same binary.
scripts/target-budget.sh cargo test --manifest-path src-tauri/Cargo.toml --test sync_disk_images --no-run

status=0
for v in "${volumes[@]}"; do
  fs="${v%%:*}"; rest="${v#*:}"; name="${rest%%:*}"; expect="${rest#*:}"
  image="$dir/dibs-$name.dmg"; mnt="$dir/mnt-$name"
  rm -f "$image"; mkdir -p "$mnt"
  hdiutil create -quiet -size 64m -fs "$fs" -volname "MP$(echo "$name" | tr '[:lower:]' '[:upper:]')" "$image"
  hdiutil attach -quiet -nobrowse -mountpoint "$mnt" "$image"
  mounted+=("$mnt")
  echo "== $fs ($(mount | grep " on $mnt " | sed 's/.*(\(.*\))/\1/'))"
  if ! DIBS_SYNC_IMAGE_DIR="$mnt" DIBS_SYNC_IMAGE_EXPECT="$expect" \
    scripts/target-budget.sh cargo test --manifest-path src-tauri/Cargo.toml --test sync_disk_images -- \
      --ignored --exact publishing_and_syncing_on_the_volume_named_by_dibs_sync_image_dir --nocapture 2>&1 |
    grep -E -A3 '^volume:|panicked|test result'; then
    status=1
  fi
  hdiutil detach -quiet "$mnt"
  mounted=("${mounted[@]/$mnt}")
  rm -f "$image"
done
exit $status
