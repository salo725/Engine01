//! Parse a bzImage and print its boot-protocol details.
//! Usage: bzimage_info <kernel>

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data = std::fs::read(&args[1]).expect("read kernel");
    let img = engine_core::arch::boot::BzImage::from_bytes(data).expect("parse bzImage");
    println!("boot protocol: 0x{:04x}", img.version);
    println!("code32_start (entry): {:#x}", img.code32_start);
    println!("payload: {} bytes", img.payload.len());
    println!("initrd_addr_max: {:#x}", img.initrd_addr_max);
    assert!(&img.header[0x202 - 0x1F1..0x206 - 0x1F1] == b"HdrS");
    println!("HdrS magic: OK");
}
