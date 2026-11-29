//! Train a dictionary from sample messages, then compress with it.

use lz4rip::block::{Decompressor, DictCompressor, DictTrainer, compress};

/// A small JSON record, as a telemetry stream might send.
fn message(i: usize) -> Vec<u8> {
    format!(
        r#"{{"sensor_id":"env-{:04x}","temperature":{}.{},"humidity":{}.{},"status":"online","location":{{"building":"HQ","floor":{},"room":"{}-{}"}}}}"#,
        i * 7919 % 65536,
        18 + i % 9,
        i % 10,
        40 + i % 20,
        i * 7 % 10,
        i % 5,
        i % 5,
        100 + i % 37,
    )
    .into_bytes()
}

fn main() {
    // Train on samples of the traffic. 2 KB suits messages under 1 KB.
    let mut trainer = DictTrainer::new(2048);
    for i in 0..500 {
        trainer.add_sample(&message(i));
    }
    let dict = trainer.train();
    println!("dictionary: {} bytes", dict.len());

    // Both sides need the same dictionary.
    let mut comp = DictCompressor::new(&dict);
    let decomp = Decompressor::with_dict(&dict);

    let (mut raw, mut plain, mut with_dict) = (0, 0, 0);
    for i in 1000..1100 {
        let msg = message(i);
        let block = comp.compress(&msg);
        assert_eq!(decomp.decompress(&block, msg.len()).unwrap(), msg);
        raw += msg.len();
        plain += compress(&msg).len();
        with_dict += block.len();
    }
    println!("100 messages: {raw} bytes, {plain} compressed, {with_dict} with the dictionary");
}
