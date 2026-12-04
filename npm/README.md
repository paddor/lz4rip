# @paddor/lz4rip

Pure Rust LZ4 block and frame codec compiled to WebAssembly. Optimized for small
messages (<8 KB) in tight loops with dictionary compression. Compresses with
lz4rip's `Standard` profile by default, at about C lz4's output size.

## Usage

```js
import { compress, decompress, init } from "@paddor/lz4rip";

await init();

const data = new TextEncoder().encode("hello world".repeat(1000));
const compressed = compress(data);
const original = decompress(compressed, data.length);
```

`compress`, `compressFrame` and `Compressor` take a profile. `"ratio"` pays when
a slow link or storage is what you wait for, `"fast"` when compression is.

| Profile                | Output vs `"standard"` | Compress speed vs `"standard"` |
| ---------------------- | ---------------------- | ------------------------------ |
| `"standard"` (default) | about C lz4's          | 230-670 MB/s, x-ray 1540 MB/s  |
| `"ratio"`              | up to 13% smaller      | 0.7-1.1x, x-ray 0.2x           |
| `"fast"`               | up to 13% larger       | 1.0-1.3x                       |

Node 24, one core of an i7-8700B: Silesia files, JSON messages, a glTF mesh.

```js
const small = compress(data, "ratio");
const frame = compressFrame(data, { profile: "fast" });
const compressor = new Compressor("ratio");
```

LZ4 frames carry their own metadata, so the decoder needs no size:

```js
import { compressFrame, decompressFrame } from "@paddor/lz4rip";

const framed = compressFrame(data, { contentChecksum: true });
const restored = decompressFrame(framed, { maxDecompressedSize: data.length });
```

Dictionaries help small messages that share structure:

```js
import { Compressor, Decompressor, DictTrainer } from "@paddor/lz4rip";

const trainer = new DictTrainer(4096);
for (const sample of samples) trainer.addSample(sample);
const dictBytes = trainer.train();

const compressor = Compressor.withDict(dictBytes);
const decompressor = Decompressor.withDict(dictBytes);
const roundTrip = decompressor.decompress(compressor.compress(data), data.length);
```

`initSyncFromBytes(bytes)` initializes from preloaded WASM bytes.

## Vite

`init()` loads `pkg/lz4rip_wasm_bg.wasm` with `new URL(..., import.meta.url)`.
Vite builds emit it as an asset. The dev server pre-bundles dependencies away
from it, so exclude the package:

```js
// vite.config.js
export default {
  optimizeDeps: { exclude: ["@paddor/lz4rip"] },
};
```

## Source

Rust source and native benchmarks:
[github.com/paddor/lz4rip](https://github.com/paddor/lz4rip)
