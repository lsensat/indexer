use std::{env, fs, path::PathBuf};

fn main() {
    let mut resources = Vec::new();
    resource(&mut resources, 0, 0, &[]);
    let mut image_id = 1;
    for (group_id, path, ico) in [
        (
            1,
            "installer/indexer.ico",
            include_bytes!("installer/indexer.ico").as_slice(),
        ),
        (
            201,
            "assets/google-account.ico",
            include_bytes!("assets/google-account.ico").as_slice(),
        ),
        (
            202,
            "assets/microsoft-account.ico",
            include_bytes!("assets/microsoft-account.ico").as_slice(),
        ),
        (
            203,
            "assets/outlook-account.ico",
            include_bytes!("assets/outlook-account.ico").as_slice(),
        ),
    ] {
        println!("cargo:rerun-if-changed={path}");
        write_icon(&mut resources, group_id, &mut image_id, ico);
    }
    println!("cargo:rerun-if-changed=installer/indexer.manifest");
    resource(
        &mut resources,
        24,
        1,
        include_bytes!("installer/indexer.manifest"),
    );
    let target = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("indexer.res");
    fs::write(&target, resources).unwrap();
    println!("cargo:rustc-link-arg-bin=indexer={}", target.display());
}

fn write_icon(resources: &mut Vec<u8>, group_id: u16, image_id: &mut u16, ico: &[u8]) {
    let count = word(&ico[4..6]);
    let mut group = ico[..6].to_vec();
    for index in 0..count {
        let start = 6 + usize::from(index) * 16;
        let entry = &ico[start..start + 16];
        let length = dword(&entry[8..12]) as usize;
        let offset = dword(&entry[12..16]) as usize;
        group.extend(&entry[..12]);
        group.extend(image_id.to_le_bytes());
        resource(resources, 3, *image_id, &ico[offset..offset + length]);
        *image_id += 1;
    }
    resource(resources, 14, group_id, &group);
}

fn resource(output: &mut Vec<u8>, kind: u16, id: u16, payload: &[u8]) {
    output.extend((payload.len() as u32).to_le_bytes());
    output.extend(32u32.to_le_bytes());
    for field in [u16::MAX, kind, u16::MAX, id] {
        output.extend(field.to_le_bytes());
    }
    output.extend(0u32.to_le_bytes());
    output.extend(0u16.to_le_bytes());
    output.extend(0u16.to_le_bytes());
    output.extend(0u32.to_le_bytes());
    output.extend(0u32.to_le_bytes());
    output.extend(payload);
    output.resize(output.len().next_multiple_of(4), 0);
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

fn dword(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}
