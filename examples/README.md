# Examples

Run one with `cargo run --example <name>`.

| Example | Shows |
|---|---|
| [`quickstart`](quickstart.rs) | block, dictionary and frame round trips |
| [`no_alloc`](no_alloc.rs) | caller buffers, stack tables, smaller tables |
| [`dictionary`](dictionary.rs) | training a dictionary |
| [`profiles`](profiles.rs) | the fast, standard and ratio profiles |
| [`frame`](frame.rs) | linked blocks, frame dictionaries, one frame per record |
| [`validate`](validate.rs) | checking untrusted blocks without decoding them |

[`lz4rip_bench`](lz4rip_bench.rs) is not an example. It is the benchmark
behind the charts: it times lz4rip, C lz4 and lz4_flex on the Silesia corpus
and caches the results for the chart generator. It lives here because examples
may use dev-dependencies and `unsafe` FFI. See
[DEVELOPMENT.md](../DEVELOPMENT.md#benchmarks).
