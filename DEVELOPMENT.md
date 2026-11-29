# Development

## Test suite

Run `scripts/test-all.sh` for formatting, Clippy, correctness tests, and
feature checks, in that order.

## Benchmarks

Set the CPU governor to `performance` before benchmarking to prevent frequency scaling from skewing results:

```sh
echo performance | sudo tee /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor
```

Pin to a single core with `taskset -c 0` to avoid cross-core migration noise.

On x86_64 Linux, `.cargo/config.toml` builds lz4rip and C lz4 with the JCC
erratum mitigation (branches kept within 32-byte boundaries). On the
Skylake-family dev machine it moves results by 5-35%, often more than code
changes do. Leave it on, so both codecs are compared with the same build
setting. A `RUSTFLAGS` environment variable replaces the Rust half, so do not
set one while benchmarking.

The bench builds lz4rip the way applications do. The release profile keeps
Cargo's default codegen units, and the bench calls the generic compressors
through `crates/bench-app`, a library crate. Compiled in the bench binary,
the encoder would be specialized on the bench's own arguments, and its
results would not match what applications get.

The Intel benchmark VM uses these host settings in its chart subtitle.

```sh
export LZ4RIP_HW_EXTRAS="performance governor,turbo off,JCC erratum mitigation"
```

The Apple M5 benchmark VM uses the host CPU and guest OS in its subtitle.

```sh
export LZ4RIP_CPU="Apple M5" LZ4RIP_HW_PREFIX="Debian 13 AArch64 VM"
```

The bench downloads the 12-file Silesia corpus into ignored `corpus/silesia/`
on first run. It writes results to `~/.cache/lz4rip/<arch>/` (and subdirs for
sweep/structured). The chart generator reads that cache and writes SVGs to
`doc/charts/<arch>/`.

Bench all impls and generate all charts:
```sh
taskset -c 0 cargo run --release --example lz4rip_bench
taskset -c 0 cargo run --release --example lz4rip_bench -- --dict-silesia
taskset -c 0 cargo run --release --example lz4rip_bench -- --structured
taskset -c 0 cargo run --release --example lz4rip_bench -- --structured-dict
taskset -c 0 cargo run --release --example lz4rip_bench -- --sweep
taskset -c 0 cargo run --release --example lz4rip_bench -- --small
taskset -c 0 cargo run --release --example lz4rip_bench -- --ratio
cargo run --manifest-path bench/Cargo.toml --bin lz4rip_charts -- all
```

`--small`, `--structured`, `--structured-dict` and `--sweep` compress with
reused compressor state, as a hot loop over messages would, both for lz4rip
and C lz4. Each timed pass walks up to 64 distinct consecutive slices of one
size, so no codec sees the same input twice in a row. Repeating one input lets
the branch predictor learn it and distorts results. `--structured`,
`--structured-dict` and `--sweep` rows hold per-message means, and each codec
decodes its own output. `--small` rows hold pass totals.

`--small` benchmarks slices (512 B to 1 MiB) of four Silesia files and writes
`small_encode.svg` and `small_decode.svg`. Every implementation decodes C
lz4's blocks (thick lines) and its own output (thin lines).

`--ratio` benchmarks the ratio profile (`RatioCompressor`) against C lz4's
HC level 2 (MID), both with reused state, on the `--sweep` slice sizes
(cache `ratio/sweep/`). Each codec decodes its own output. Its chart is
`ratio_sweep.svg`, which draws lz4rip's default mode in faint gray as a
reference, from the `--sweep` cache. `lz4rip_charts ratio` draws only that
chart.

Rerun only lz4rip (other impls served from cache), then regenerate charts:
```sh
taskset -c 0 cargo run --release --example lz4rip_bench -- --impl lz4rip
cargo run --manifest-path bench/Cargo.toml --bin lz4rip_charts -- all
```

Clear a specific impl's cache to force re-bench:
```sh
rm ~/.cache/lz4rip/x86_64/lz4rip.jsonl
```

Optional local hardware labels can live in ignored `.chart_hw`:

```text
prefix=Linux VM on a 2018 Mac Mini
postfix=performance governor, turbo off
```

The chart tool reads `.chart_hw` from the current dir or parent dir. Env vars
`LZ4RIP_HW_PREFIX`, `LZ4RIP_HW_POSTFIX`, and `LZ4RIP_HW_EXTRAS` override or
extend local detection.

## Releasing

`release-plz` runs on every push to `main`
(`.github/workflows/release-plz.yml`). It opens or updates a release PR,
creates annotated tags after merge, publishes to crates.io, and creates
GitHub releases. Configuration lives in `release-plz.toml`.

Publishing uses crates.io trusted publishing through GitHub Actions OIDC.
Do not add a crates.io token secret.

### Steps

1. **Review the release-plz PR.** Verify semver bumps and dependency versions
   for every affected crate.

2. **Curate changelogs.** Insert a new `## [x.y.z]` section immediately below
   `## [Unreleased]` for each bumped crate and place its release notes there.
   Never rename or modify an existing versioned section.

3. **Bump the WASM package.** Update `jsr/deno.json`, `npm/package.json`,
   and `jsr/wasm/Cargo.toml`.

4. **Build and verify.** Run the JSR and npm commands below and any additional
   release audit warranted by the changes.

5. **Merge the release PR after CI passes.** Monitor `release-plz` for crate
   publication and `.github/workflows/jsr.yml` for JSR publication.
   JSR rejects duplicate versions.

6. **Confirm publication.** Verify every intended crate version on crates.io
   and the new package version on each JavaScript registry. Run roundtrips
   against the published packages, including a bundled JSR roundtrip.

```bash
cd jsr
bash build.sh
deno task test
```

Use Deno 2.8.3 or newer for the bundled tests. They cover standalone bundles,
synchronous bytes, and initialization races. Bundled default initialization
runs without file or network permissions.

### npm

`@paddor/lz4rip` publishes to npm from `.github/workflows/release-npm.yml`.
The workflow version comes from an `lz4rip-npm-v*` tag or the manual
`workflow_dispatch` input. It builds the WASM package with web bindings, runs
Node tests, packs the tarball, smoke-tests an installed tarball, then publishes
from the `npm` environment.

```bash
cd npm
npm test
npm run pack:dry
```

Publishing uses npm trusted publishing with GitHub Actions OIDC. In npm,
configure a trusted publisher for `@paddor/lz4rip` before tagging:

```text
GitHub owner: paddor
GitHub repository: lz4rip
Workflow filename: release-npm.yml
Environment name: npm
Allowed action: npm publish
```

A trusted publisher needs an existing package. For the first release, add a
publish-capable GitHub Actions secret named `NPM_TOKEN`, run
`.github/workflows/release-npm.yml`, then remove or rotate that token and
configure the trusted publisher before the next CI release.

```bash
git tag -a lz4rip-npm-v0.2.20 -m "lz4rip npm 0.2.20"
git push origin lz4rip-npm-v0.2.20
gh run watch --repo paddor/lz4rip --exit-status
```

## Fuzzing

Requires nightly:
```sh
cargo +nightly fuzz run fuzz_roundtrip
cargo +nightly fuzz run fuzz_roundtrip_frame
cargo +nightly fuzz run fuzz_decomp_corrupt_block
cargo +nightly fuzz run fuzz_decomp_corrupt_frame
cargo +nightly fuzz run fuzz_decomp_no_output_leak
cargo +nightly fuzz run fuzz_roundtrip_cpp_compress
cargo +nightly fuzz run fuzz_validate_block
cargo +nightly fuzz run fuzz_validate_block_dict
cargo +nightly fuzz run fuzz_decoder_reuse
```

## Feature flags

- `frame`: LZ4 frame format support. Implies `std`. Enabled by default.
- `std`: standard library dependency. Enabled by default.
- `nightly`: enables nightly-only `#[optimize(size)]` on cold paths. Not required for correctness or performance on stable.
