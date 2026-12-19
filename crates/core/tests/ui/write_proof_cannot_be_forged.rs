use ferrodisk_core::io::{BlockWrite, MemDisk, WriteProof};

fn main() {
    let mut d = MemDisk::new(4096, 512);
    // Writing without the guard needs a WriteProof, which can't be made here.
    let proof = WriteProof { _private: () };
    d.write_at(&proof, 0, &[0u8; 512]).unwrap();
}
