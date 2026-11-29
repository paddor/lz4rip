//! Check untrusted blocks before decoding them.
//!
//! Validation checks the whole block: its syntax, match offsets and exact
//! decoded size. It writes no output and needs no `alloc`, and its memory use
//! does not depend on the decoded size.

use lz4rip::block::{compress, validate_block, validate_block_with_dict};

fn main() {
    let input = b"record group, record group, record group";
    let block = compress(input);

    let checked = validate_block(&block, input.len()).unwrap();
    assert_eq!(checked.decoded_len, input.len());

    // A wrong size or a cut block fails.
    assert!(validate_block(&block, input.len() + 1).is_err());
    assert!(validate_block(&block[..block.len() - 1], input.len()).is_err());

    // Blocks that decode with a dictionary validate against it: offsets may
    // reach into it.
    let dict = b"record group";
    assert!(validate_block_with_dict(&block, input.len(), dict).is_ok());
    println!("{} byte block: valid", block.len());
}
