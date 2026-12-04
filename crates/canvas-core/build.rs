use std::io::Write;

fn main() {
    println!("cargo:rerun-if-changed=src/store.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let source = std::fs::read("src/store.rs").expect("src/store.rs can be read");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in source.iter().filter(|b| **b != b'\r') {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let format = ((hash >> 32) ^ (hash & 0xffff_ffff)) as u32 | 1;
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo gives an output folder"));
    let mut file = std::fs::File::create(out.join("store_format.rs")).expect("the format file can be written");
    write!(file, "{format}u32").expect("the format file can be written");
}
