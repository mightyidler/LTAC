use std::{
    collections::BTreeMap,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::Arc,
};
use windows_sys::Win32::{
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GdiFlush, SelectObject,
    },
    UI::{
        Shell::SHDefExtractIconW,
        WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON},
    },
};

pub(super) type Cache = BTreeMap<PathBuf, Option<Arc<gpui::RenderImage>>>;

pub(super) fn update(cache: &mut Cache, paths: &[PathBuf]) {
    cache.retain(|path, _| paths.contains(path));
    for path in paths {
        cache.entry(path.clone()).or_insert_with(|| load(path));
    }
}

fn load(path: &Path) -> Option<Arc<gpui::RenderImage>> {
    // Request enough source pixels for the 24 DIP icon at high Windows scale factors.
    const SIZE: i32 = 96;
    struct Icon(HICON);
    impl Drop for Icon {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { DestroyIcon(self.0) };
            }
        }
    }
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut icon = Icon(null_mut());
    if unsafe { SHDefExtractIconW(path.as_ptr(), 0, 0, &mut icon.0, null_mut(), SIZE as u32) } != 0
        || icon.0.is_null()
    {
        return None;
    }

    // Drawing on black and white recovers transparency for both alpha icons and legacy masks.
    let black = draw(icon.0, SIZE, 0)?;
    let white = draw(icon.0, SIZE, 255)?;
    let pixels = black
        .as_chunks::<4>()
        .0
        .iter()
        .zip(white.as_chunks::<4>().0)
        .flat_map(|(black, white)| {
            let alpha = 255 - white[0].saturating_sub(black[0]);
            let channel = |value: u8| {
                if alpha == 0 {
                    0
                } else {
                    (u16::from(value) * 255 / u16::from(alpha)).min(255) as u8
                }
            };
            [
                channel(black[0]),
                channel(black[1]),
                channel(black[2]),
                alpha,
            ]
        })
        .collect();
    let pixels = image::RgbaImage::from_raw(SIZE as u32, SIZE as u32, pixels)?;
    Some(Arc::new(gpui::RenderImage::new([image::Frame::new(
        pixels,
    )])))
}

fn draw(icon: HICON, size: i32, background: u8) -> Option<Vec<u8>> {
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut output = None;
        if !bitmap.is_null() {
            let previous = SelectObject(dc, bitmap);
            if !previous.is_null() && !bits.is_null() {
                let count = (size * size * 4) as usize;
                std::ptr::write_bytes(bits.cast::<u8>(), background, count);
                if DrawIconEx(dc, 0, 0, icon, size, size, 0, null_mut(), DI_NORMAL) != 0 {
                    GdiFlush();
                    output = Some(std::slice::from_raw_parts(bits.cast(), count).to_vec());
                }
                SelectObject(dc, previous);
            }
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
        output
    }
}

#[test]
fn windows_executable_icon_has_high_resolution_and_transparency() {
    let exe = PathBuf::from(std::env::var_os("WINDIR").unwrap()).join("explorer.exe");
    let icon = load(&exe).expect("Windows Explorer has an executable icon");
    assert_eq!(icon.size(0).width.0, 96);
    let (pixels, _) = icon.as_bytes(0).unwrap().as_chunks::<4>();
    assert!(pixels.iter().any(|pixel| pixel[3] == 0));
    assert!(pixels.iter().any(|pixel| pixel[3] == 255));
}
