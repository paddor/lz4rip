# Development

## Test suite

Run `scripts/test-all.sh` for formatting, Clippy, correctness tests, and
feature checks, in that order.

## Performance gate

`lz4rip_perf_verify` measures throughput and ratio for the ways lz4rip is
used: one-shot block calls, a kept `Compressor`, the standard and ratio
profiles, dictionary compressors, `FrameEncoder` with independent, linked,
standard and ratio-profile blocks, and the matching decoders (`decompress`,
`decompress_into`, a dictionary `Decompressor`, `FrameDecoder`). Inputs run
from 64 B messages to 4 MiB streams: generated logs, sensor records,
training metric points, random bytes, Arrow-like `Int64` and `Float64`
columns, and slices of every Silesia file. It fails when a case falls below
its floor. Each case runs in a fresh worker process pinned to one CPU and
reports the best of 7 rounds; a pass over the 78 cases takes about 30 s
per build. Like the bench, the gate calls lz4rip through a library crate
(`bench/src/lib.rs`). Small cases move by up to 20% with where the heap puts
their buffers, so workers run with a fixed `argv[0]` and fixed-size corpus
paths: where the binary and the corpus lie does not change the results.

```sh
cargo run --release --manifest-path bench/Cargo.toml --bin lz4rip_perf_verify -- \
  --builds all
```

Code generation differs between builds, so `--builds` builds the gate several
ways and runs each, serially:

| Build | Flags |
|-------|-------|
| `repo` | the repository's `.cargo/config.toml`: the JCC erratum flag on x86_64; elsewhere every function on a 64-byte line |
| `portable` | as dependent crates build, but every function on a 64-byte line (`-Cllvm-args=-align-all-functions=6`) |
| `portable-lto` | portable with fat LTO and one codegen unit |

Without the JCC erratum flag, a hot loop's speed on Skylake-family CPUs
depends on its address mod 32, and any code placed before it moves that
address: the same encoder loop ran 11% slower at 0 mod 32 than at 16. The
portable builds pin every function to a 64-byte line, so a change elsewhere
in the binary cannot move them below their floors. On AArch64 the `repo`
build has no other flags and is pinned too: on the Apple M5, a kept
`Compressor` on 64 B inputs measured 20% apart at two placements of the same
code.

Without `--builds`, the gate runs as built: from the repository root that
is `repo`, but on AArch64 without the pin, which `--builds repo` adds.

Floors are per machine and per build, in the ignored `.perf_hw` at the
repository root:

```text
[portable.compressor]
1k_mb_s=439.2
1k_ratio=1.853
```

Keys are `<case>_mb_s` and, for encode cases, `<case>_ratio`. Without the
file, loose smoke floors catch only collapses. To set floors, run a
known-good build on an idle machine and review the file:

```sh
cargo run --release --manifest-path bench/Cargo.toml --bin lz4rip_perf_verify -- \
  --builds all --repeat 5 --suggest 0.95 > .perf_hw
```

`--suggest F` keeps `F` of each case's median throughput, or less for a case
whose `--repeat` runs spread widely: three spreads below the median, but no
less than 85%. On the Intel dev VM, five processes of one build spread by
0.3-0.5% at the median and 1-2% at the 90th percentile. On the Apple M5 VM
they spread by 1.2-1.7% and 5-7%, and single processes of a few `compressor`
cases run up to 25% slower there, so those floors drop to 85%. Floors only
hold for the machine and toolchain they were measured on; reset them from a
known-good build after a toolchain update.

Options: `--builds LIST` (comma-separated, or `all`), `--list`, `--case NAME`
(a section or one case, repeatable), `--repeat N` (median of N worker
processes), and `--measure-only`. `LZ4RIP_PERF_CPU` picks the pinned CPU
(`none` to leave it unpinned), `LZ4RIP_PERF_ROUNDS` and `LZ4RIP_PERF_ROUND_MS`
set the timing, `LZ4RIP_PERF_HW` names another floors file, and
`LZ4RIP_PERF_CORPUS` another Silesia directory. Without all 12 Silesia files
(`lz4rip_bench` downloads them to `corpus/silesia/`), the `silesia` cases are
skipped. Each build goes to `perf-<build>` next to the gate's own target
directory.

Run the gate with `--builds all` before merging encoder or decoder changes
and before each release. A case below its floor is measured once more,
keeping the faster run. To compare two commits more finely than the floors
allow, build the gate in a worktree for each and run them alternately.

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

The x86_64 charts are benched on an AWS c7a.2xlarge (AMD EPYC 9R14, Zen 4)
with nothing else running. Its CPU frequency cannot be fixed. Never mix rows
from two machines: bench every codec again on a new one.

```sh
export LZ4RIP_HW_PREFIX="AWS c7a.2xlarge"
```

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

lz4rip's three profiles are separate codecs: `lz4rip` (`Fast`),
`lz4rip standard` and `lz4rip ratio`. The whole-file run (no flag) also
benchmarks C lz4's HC level 2 (MID), the `Ratio` profile's peer, for
`tradeoff.svg` (compression speed against ratio); `summary.svg` draws the
three profiles next to each other, and C lz4's default next to its HC level 2.
Line charts draw lz4rip's lines last, so no other codec covers them. `--sweep` runs every profile with and
without the 2 KiB dictionary, C lz4 with and without it, its HC level 2,
and lz4_flex, for `sweep.svg` (no dictionary) and `sweep_dict2k.svg`.
`--structured`, `--structured-dict` and `--small` (`small_encode.svg`) run
the profiles too. `lz4rip_charts tradeoff` or `sweep-dict2k` draw one chart.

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

Requires nightly. `cargo +nightly fuzz list` lists the targets:
```sh
cargo +nightly fuzz run fuzz_roundtrip
cargo +nightly fuzz run fuzz_decomp_corrupt_block -- -max_total_time=60
```

Feature flags are listed in [README.md](README.md#features).
