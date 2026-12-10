#!/usr/bin/env bash
# scripts/container/local-builder.sh NAME up|down|gates|run|pull ... — scripts/ec2/builder.sh's
# commands, on a container of this Mac's instead of an EC2 host. builder.sh hands over to it for
# `DIBS_BUILDER=docker:NAME`, so the release gate runs unchanged:
#
#   DIBS_BUILDER=docker:dibs-gate bash scripts/release-gate.sh
#
# Why: on 2026-11-21 the account admin turned on VPC Block Public Access, so the EC2 builders cannot
# reach SSM, and the owner chose to respect it. On 2026-12-07 the owner chose this container over
# host builds for the 0.5.0 gate: the compiles stay inside the container's VM, which is what the
# 2026-11-05 rule asks ("run any type of builds or binaries etc in docker containers directly").
#
# The container is NAME, from the image DIBS_GATE_IMAGE (dibs-gate:1, scripts/container/Dockerfile.gate),
# created on first use and kept between runs, so its targets stay warm (`down` stops it; `docker rm -f
# NAME` gives the disk back). It publishes no port and mounts nothing of the Mac's: the tree goes in on
# stdin as a tar and only the paths `pull` names come out, exactly as through the EC2 bucket.
#
# DIBS_CONTAINER_JOBS (2) caps cargo's jobs, and DIBS_FUZZ_BATCH (8) how many fuzz targets run
# at once (scripts/fuzz-gate.sh): the container's VM shares this Mac's memory, which is the constraint
# AGENTS.md's `-j 2` is about. With 4 jobs and all 33 fuzz targets at once, the gate ran the Mac out of
# memory and was killed (2026-12-07).
set -euo pipefail
cd "$(dirname "$0")/../.."

NAME="${1:?usage: $0 NAME up|down|gates|run|pull ...}"
shift
IMAGE="${DIBS_GATE_IMAGE:-dibs-gate:1}"
TREE="${DIBS_TREE:-$(basename "$PWD")}"
JOBS="${DIBS_CONTAINER_JOBS:-2}"

usage() { sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

ensure() {
  if [ "$(docker inspect -f '{{.State.Running}}' "$NAME" 2>/dev/null)" = true ]; then return 0; fi
  if docker inspect "$NAME" >/dev/null 2>&1; then
    docker start "$NAME" >/dev/null
  else
    docker image inspect "$IMAGE" >/dev/null 2>&1 ||
      { echo "no image $IMAGE: docker build -f scripts/container/Dockerfile.gate -t $IMAGE scripts/container" >&2; exit 1; }
    # /mnt/tiny: the 16 MB filesystem the chaos tests' "disk full" cases write to, as an EC2 builder
    # mounts it from fstab.
    # --init: an init as PID 1 that reaps orphans, as systemd does on an EC2 builder. Without it PID 1
    # is `sleep infinity`, a background job a test's shell leaves behind stays a zombie forever, and
    # the tests that wait for it to be gone (shell::run's `the_timeout_stops_a_background_job_too`)
    # hung the first gate run for 22 minutes (2026-12-07).
    docker run -d --init --name "$NAME" --tmpfs /mnt/tiny:rw,size=16m,mode=1777 "$IMAGE" >/dev/null
  fi
}

# The tree as a tar on stdout: `git archive HEAD` for --head, else the working tree uncommitted, as
# builder.sh's push_tree sends it. Never ./.superpowers: the untracked plan ledger is scratch, and no
# check may scan it (the 0.5.1 plan's pre-flight F16).
tree_tar() {
  if [ "$1" = --head ]; then
    git archive HEAD
  else
    COPYFILE_DISABLE=1 tar -c --no-xattrs --no-mac-metadata --exclude=./node_modules --exclude=./src-tauri/target \
      --exclude=./.git --exclude=./.superpowers --exclude=./release --exclude=./test-results --exclude=./playwright-report .
  fi
}

# gates.sh, copied in under its own content's id, so a run reads the copy it was started with.
push_gates() {
  local g
  g="/tmp/dibs-gates-$(git hash-object scripts/container/gates.sh).sh"
  docker exec "$NAME" test -f "$g" 2>/dev/null || docker cp scripts/container/gates.sh "$NAME:$g" >/dev/null
  echo "$g"
}

in_container() {
  local mode="$1" g
  shift
  ensure
  g="$(push_gates)"
  tree_tar "$mode" | docker exec -i -u builder -e CARGO_BUILD_JOBS="$JOBS" -e DIBS_TARGET_PRUNE="${DIBS_TARGET_PRUNE:-1}" \
    -e DIBS_FUZZ_BATCH="${DIBS_FUZZ_BATCH:-8}" \
    "$NAME" bash "$g" "$TREE" "$@"
}

case "${1:-}" in
  up) ensure && echo "running: $NAME" ;;
  down) docker stop "$NAME" >/dev/null 2>&1 || true ;;
  gates)
    shift
    mode=""; [ "${1:-}" = --head ] && mode=--head
    in_container "$mode" gates ;;
  run)
    shift
    mode=""; [ "${1:-}" = --head ] && { mode=--head; shift; }
    in_container "$mode" bash -c "$*" ;;
  pull)
    shift
    [ $# -gt 0 ] || { echo "usage: $0 NAME pull PATH..." >&2; exit 2; }
    docker exec -u builder -w "/home/builder/work/$TREE" "$NAME" tar -c "$@" | tar -x -v -f - ;;
  *) usage ;;
esac
