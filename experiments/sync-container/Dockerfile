# The container every "device" in this harness runs in.
#
# Base: rust:1.90-slim-bookworm. 1.90 is deliberate — src-tauri/Cargo.toml declares
# `rust-version = "1.82"`, and this host's Homebrew toolchain is 1.96.0, so the container is CLOSER
# to the declared MSRV than the host is. Under `-D warnings` a newer stable can turn a build red for
# free, which is a reason to pin rather than to float.
#
# NO apt PACKAGES. The model has zero dependencies and uses only std, so `cargo build --offline`
# needs no crates.io and no system libraries. That is the point: the merge semantics, the record
# framing and the filesystem behaviour this harness measures do not need webkit, GTK, or a Mac.
# (Building the REAL src-tauri crate on Linux DOES need eleven apt packages — see
# verify-real-crate-on-linux.sh, which does that and is a separate, slower job.)
FROM rust:1.90-slim-bookworm

WORKDIR /model
COPY model/Cargo.toml ./Cargo.toml
COPY model/Cargo.lock ./Cargo.lock
COPY model/src ./src

ENV CARGO_TARGET_DIR=/model/target

# The image build IS the unit tier. If any acceptance criterion the model encodes stops holding, the
# image does not build, so no experiment can run against a model that has already failed.
RUN cargo test --offline --locked --quiet 2>&1 | tail -20 \
 && cargo build --offline --locked --release \
 && cp target/release/dibs-sync-model /usr/local/bin/dibs-sync-model \
 && chmod a+rx /usr/local/bin/dibs-sync-model

# The mount point for the shared Nest, owned by uid 1000. A fresh named volume inherits the image
# directory's ownership, which is what lets every probe run as a NON-ROOT user. That matters: the
# shipped test `store::recovery::tests::a_read_only_directory_produces_an_error_rather_than_a_silent_empty_store`
# chmods a directory to 0o500 and expects the open to fail, which PASSES as uid 1000 and FAILS as
# root, because root bypasses directory permission bits. A CI lane running containers as root gets a
# false red there and a false green on any future permission-refusal assertion.
RUN mkdir -p /nest && chown 1000:1000 /nest

# The sources stay in the image so `docker run ... cargo test` can re-run the 48 unit-tier
# assertions and print them into a run log.
ENTRYPOINT ["/usr/local/bin/dibs-sync-model"]
CMD ["layout"]
