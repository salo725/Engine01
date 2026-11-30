//! List (and optionally extract) files from an ISO 9660 image.
//! Usage: iso_ls <image.iso> [extract-name output]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = std::path::PathBuf::from(&args[1]);
    let f = std::fs::File::open(&path).expect("open iso");
    let mut iso = engine_image::iso::IsoReader::open(f).expect("parse iso");
    let entries = iso.walk().expect("walk");
    for e in &entries {
        println!(
            "{}{} {}",
            if e.is_dir { "d " } else { "f " },
            e.path,
            e.size
        );
    }
    if args.len() >= 4 {
        let needle = &args[2];
        let out = &args[3];
        match iso.find(needle).expect("find") {
            Some(entry) => {
                let data = iso.read_file(&entry).expect("read");
                std::fs::write(out, &data).expect("write");
                println!("extracted {} ({} bytes) -> {}", entry.path, data.len(), out);
            }
            None => println!("NOT FOUND: {needle}"),
        }
    }
}
