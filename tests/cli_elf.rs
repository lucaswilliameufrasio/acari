#![cfg(target_os = "linux")]

#[test]
fn cli_has_no_graphical_shared_library_dependencies() {
    let binary = std::fs::read(env!("CARGO_BIN_EXE_acari")).unwrap();
    let dependencies = elf_needed(&binary);
    assert!(
        !dependencies.is_empty(),
        "expected a dynamically linked CLI"
    );
    // An allowlist: any new shared library (graphics or not) must be a
    // deliberate decision, because the CLI runs on servers and in containers.
    const ALLOWED: &[&[u8]] = &[
        b"libc.so",
        b"libm.so",
        b"libgcc_s.so",
        b"ld-linux",
        b"libpthread.so",
        b"libdl.so",
        b"librt.so",
        b"libutil.so",
    ];
    for name in dependencies {
        assert!(
            ALLOWED.iter().any(|allowed| name.starts_with(allowed)),
            "CLI requires {}",
            String::from_utf8_lossy(name)
        );
    }
}

/// Read DT_NEEDED from Cargo's ELF artifact without requiring binutils.
fn elf_needed(binary: &[u8]) -> Vec<&[u8]> {
    assert_eq!(&binary[..4], b"\x7fELF");
    assert!(matches!(binary[5], 1 | 2), "unknown ELF byte order");
    let read = |offset: usize, width: usize| {
        let mut bytes = [0; 8];
        let field = &binary[offset..offset + width];
        if binary[5] == 1 {
            bytes[..width].copy_from_slice(field);
            u64::from_le_bytes(bytes) as usize
        } else {
            bytes[8 - width..].copy_from_slice(field);
            u64::from_be_bytes(bytes) as usize
        }
    };
    let (word, header_table, entry_size, data_offset, data_size, link) = match binary[4] {
        1 => (4, 32, 46, 16, 20, 24), // ELF32
        2 => (8, 40, 58, 24, 32, 40), // ELF64
        other => panic!("unknown ELF class {other}"),
    };
    let table = read(header_table, word);
    let stride = read(entry_size, 2);
    let count = read(entry_size + 2, 2);
    let dynamic = (0..count)
        .map(|index| table + index * stride)
        .find(|&header| read(header + 4, 4) == 6) // SHT_DYNAMIC
        .expect("missing ELF dynamic section");
    let strings = table + read(dynamic + link, 4) * stride;
    let strings_start = read(strings + data_offset, word);
    let strings_end = strings_start + read(strings + data_size, word);
    let start = read(dynamic + data_offset, word);
    let end = start + read(dynamic + data_size, word);
    (start..end)
        .step_by(2 * word)
        .take_while(|&entry| read(entry, word) != 0) // DT_NULL
        .filter(|&entry| read(entry, word) == 1) // DT_NEEDED
        .map(|entry| {
            let name = strings_start + read(entry + word, word);
            let tail = &binary[name..strings_end];
            &tail[..tail.iter().position(|&byte| byte == 0).unwrap()]
        })
        .collect()
}
