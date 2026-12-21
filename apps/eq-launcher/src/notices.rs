//! Packaged Windows builds carry the license texts inside the signed EXE.
use std::io::{self, Write};

pub fn write_to(output: &mut impl Write) -> io::Result<()> {
    let data = include_bytes!(env!("EQ_LAUNCHER_NOTICES"));
    let mut decoder = flate2::read::ZlibDecoder::new(&data[..]);
    io::copy(&mut decoder, output)?;
    output.flush()
}

pub fn save() -> io::Result<()> {
    if let Some(path) = rfd::FileDialog::new()
        .set_title("Save licenses")
        .set_file_name("EQ Launcher licenses.txt")
        .add_filter("Text", &["txt"])
        .save_file()
    {
        write_to(&mut std::fs::File::create_new(path)?)?;
    }
    Ok(())
}
