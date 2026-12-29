use anyhow::{Result, ensure};
use image::{
    ExtendedColorType, ImageFormat,
    codecs::ico::{IcoEncoder, IcoFrame},
    imageops::{FilterType, resize},
};
use std::{fs, path::Path};

fn encode(original: &[u8]) -> Result<Vec<u8>> {
    let image = image::load_from_memory_with_format(original, ImageFormat::Png)?.into_rgba8();
    ensure!(
        image.width() == image.height() && image.width() >= 256,
        "Expected a square PNG at least 256 pixels across"
    );
    let mut frames = Vec::new();
    for size in [16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 128, 256] {
        let resized = resize(&image, size, size, FilterType::Lanczos3);
        frames.push(IcoFrame::as_png(
            &resized,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    let mut bytes = Vec::new();
    IcoEncoder::new(&mut bytes).encode_images(&frames)?;
    Ok(bytes)
}

pub fn generate(source: Option<&Path>) -> Result<()> {
    let png = Path::new("resources/icons/app/icon.png");
    let original = fs::read(source.unwrap_or(png))?;
    let icon = encode(&original)?;
    if source.is_some() {
        fs::write(png, original)?;
    }
    fs::write(png.with_extension("ico"), icon)?;
    Ok(())
}

#[test]
fn icon_has_thirteen_native_sizes() -> Result<()> {
    let bytes = encode(&fs::read("../resources/icons/app/icon.png")?)?;
    assert_eq!(&bytes[..6], &[0, 0, 1, 0, 13, 0]);
    assert_eq!(bytes[6], 16);
    assert_eq!(bytes[6 + 12 * 16], 0);
    Ok(())
}
