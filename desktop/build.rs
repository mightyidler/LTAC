fn main() {
    println!("cargo:rerun-if-changed=../resources/icons/app/icon.ico");
    println!("cargo:rerun-if-changed=../resources/fonts/pretendard/PretendardVariable.woff2");
    let mut source =
        include_bytes!("../resources/fonts/pretendard/PretendardVariable.woff2").as_slice();
    let mut font = woff2_patched::convert_woff2_to_ttf(&mut source).expect("Pretendard font");
    track_ui_font(&mut font);
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    build_taskbar_extension(&out);
    std::fs::write(out.join("LtacUi.ttf"), font).unwrap();
    winresource::WindowsResource::new()
        .set_icon("../resources/icons/app/icon.ico")
        .set("FileDescription", "LTAC")
        .set("CompanyName", "LTAC")
        .set("ProductName", "LTAC")
        .compile()
        .expect("Windows resources");
}

fn build_taskbar_extension(out: &std::path::Path) {
    println!("cargo:rerun-if-changed=native/taskbar.cpp");
    println!("cargo:rerun-if-changed=native/taskbar.def");
    let compiler = cc::Build::new().cpp(true).get_compiler();
    let mut command = compiler.to_command();
    command.current_dir(out);
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("native/taskbar.cpp");
    let exports = source.with_extension("def");
    if compiler.is_like_msvc() {
        let mut export_option = std::ffi::OsString::from("/DEF:");
        export_option.push(&exports);
        command
            .args([
                "/std:c++17",
                "/LD",
                "/MT",
                "/EHsc",
                "/Fe:LtacTaskbarExtension.dll",
            ])
            .arg(&source)
            .args([
                "/link",
                "user32.lib",
                "ole32.lib",
                "oleaut32.lib",
                "uuid.lib",
                "runtimeobject.lib",
            ])
            .arg(export_option);
    } else {
        command
            .args([
                "-std=c++17",
                "-shared",
                "-static",
                "-o",
                "LtacTaskbarExtension.dll",
            ])
            .arg(&source)
            .arg(exports)
            .args([
                "-luser32",
                "-lole32",
                "-loleaut32",
                "-luuid",
                "-lruntimeobject",
            ]);
    }
    assert!(
        command
            .status()
            .expect("start the taskbar compiler")
            .success()
    );
    // Exercise the native painter in its own test process, never in Explorer.
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rerun-if-changed=native/taskbar_xaml_test.manifest");
        for name in ["taskbar_test", "taskbar_xaml_test"] {
            println!("cargo:rerun-if-changed=native/{name}.cpp");
            let mut test = compiler.to_command();
            test.current_dir(out);
            let source = source.with_file_name(format!("{name}.cpp"));
            // A debug-only or mock-only test misses optimized WinRT dispatch failures.
            if name == "taskbar_xaml_test" {
                // WindowsXamlManager checks the host EXE's maxversiontested.
                let manifest = source.with_extension("manifest");
                if compiler.is_like_msvc() {
                    test.args(["/O2", "/RTC-"]);
                } else {
                    std::fs::copy(manifest, out.join("xaml.manifest")).unwrap();
                    std::fs::write(out.join("xaml.rc"), "1 24 \"xaml.manifest\"\n").unwrap();
                    assert!(
                        std::process::Command::new("windres")
                            .current_dir(out)
                            .args(["xaml.rc", "-O", "coff", "-o", "xaml.o"])
                            .status()
                            .expect("compile XAML test manifest")
                            .success()
                    );
                    test.args(["-O3", "xaml.o"]);
                }
            }
            if compiler.is_like_msvc() {
                test.args(["/std:c++17", "/MT", "/EHsc"])
                    .arg(format!("/Fe:{name}.exe"))
                    .arg(&source)
                    .args([
                        "/link",
                        "user32.lib",
                        "ole32.lib",
                        "oleaut32.lib",
                        "uuid.lib",
                        "runtimeobject.lib",
                    ]);
                if name == "taskbar_xaml_test" {
                    let mut input = std::ffi::OsString::from("/MANIFESTINPUT:");
                    input.push(source.with_extension("manifest"));
                    test.args(["/MANIFEST:EMBED"]).arg(input);
                }
            } else {
                test.args(["-std=c++17", "-static", "-o"])
                    .arg(format!("{name}.exe"))
                    .arg(source)
                    .args([
                        "-luser32",
                        "-lole32",
                        "-loleaut32",
                        "-luuid",
                        "-lruntimeobject",
                    ]);
            }
            assert!(test.status().expect("compile taskbar tests").success());
        }
    }
}

// GPUI uses the same advances for measurement, wrapping, hit-testing and painting.
// Bake the old UI's -0.01em into the bundled face so those paths agree.
fn track_ui_font(font: &mut Vec<u8>) {
    let read_u16 = |bytes: &[u8], offset| u16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
    let read_u32 =
        |bytes: &[u8], offset| u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let record = |tag: &[u8; 4]| {
        (0..usize::from(read_u16(font, 4)))
            .map(|i| 12 + i * 16)
            .find(|&entry| &font[entry..entry + 4] == tag)
            .unwrap()
    };
    let head = record(b"head");
    let hhea = record(b"hhea");
    let hmtx = record(b"hmtx");
    let name = record(b"name");
    let table = |entry| read_u32(font, entry + 8) as usize;
    let (head_start, hhea_start, metrics_start, name_start) =
        (table(head), table(hhea), table(hmtx), table(name));
    let metric_count = usize::from(read_u16(font, hhea_start + 34));
    let spacing = (read_u16(font, head_start + 18) + 50) / 100;
    let metrics = &mut font[metrics_start..metrics_start + metric_count * 4];
    let mut max_advance = 0;
    for metric in metrics.as_chunks_mut::<4>().0 {
        // Nonspacing marks must keep zero advance.
        let advance = read_u16(metric, 0);
        let advance = advance - spacing.min(advance.saturating_sub(1));
        metric[..2].copy_from_slice(&advance.to_be_bytes());
        max_advance = max_advance.max(advance);
    }
    font[hhea_start + 10..hhea_start + 12].copy_from_slice(&max_advance.to_be_bytes());

    // The upstream OFL reserves the Pretendard name. Rename the family and
    // variable instances while preserving credit, license and style metadata.
    let old_name = &font[name_start..name_start + read_u32(font, name + 12) as usize];
    assert_eq!(read_u16(old_name, 0), 0, "expected format-0 naming table");
    let strings = usize::from(read_u16(old_name, 4));
    let mut names = old_name[..strings].to_vec();
    for entry in (6..6 + usize::from(read_u16(old_name, 2)) * 12).step_by(12) {
        let start = strings + usize::from(read_u16(old_name, entry + 10));
        let length = usize::from(read_u16(old_name, entry + 8));
        let bytes = &old_name[start..start + length];
        let renamed;
        let bytes = match read_u16(old_name, entry + 6) {
            1 | 3 | 4 | 6 | 16 | 25 | 258 | 260 | 262 | 264 | 266 | 268 | 270 | 272 => {
                assert_eq!(read_u16(old_name, entry), 3, "expected Unicode font name");
                let units: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes)
                    .collect();
                renamed = String::from_utf16(&units)
                    .unwrap()
                    .replace("Pretendard Variable", "LTAC UI")
                    .replace("PretendardVariable", "LTACUI")
                    .encode_utf16()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>();
                &renamed[..]
            }
            _ => bytes,
        };
        let offset = u16::try_from(names.len() - strings).expect("font name offset");
        let length = u16::try_from(bytes.len()).expect("font name length");
        names[entry + 8..entry + 10].copy_from_slice(&length.to_be_bytes());
        names[entry + 10..entry + 12].copy_from_slice(&offset.to_be_bytes());
        names.extend_from_slice(bytes);
    }
    let name_length = names.len() as u32;
    // Leave the remaining table offsets intact and move the rebuilt name table.
    let old_name_end = name_start + old_name.len();
    font[name_start..old_name_end].fill(0);
    font.resize(font.len().next_multiple_of(4), 0);
    let new_start = font.len() as u32;
    font.extend_from_slice(&names);
    font.resize(font.len().next_multiple_of(4), 0);
    font[name + 8..name + 12].copy_from_slice(&new_start.to_be_bytes());
    font[name + 12..name + 16].copy_from_slice(&name_length.to_be_bytes());
    font[head_start + 8..head_start + 12].fill(0);
    for entry in [head, hhea, hmtx, name] {
        let start = read_u32(font, entry + 8) as usize;
        let length = read_u32(font, entry + 12) as usize;
        let sum = checksum(&font[start..start + length]);
        font[entry + 4..entry + 8].copy_from_slice(&sum.to_be_bytes());
    }
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(font));
    font[head_start + 8..head_start + 12].copy_from_slice(&adjustment.to_be_bytes());
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}
