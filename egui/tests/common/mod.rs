//! Builds a tiny but structurally valid Windows minidump for tests. Port of test/helpers/minidump.js.
#![allow(dead_code)]

pub struct Mod {
    pub name: &'static str,
    pub base: u64,
    pub size: u32,
}

pub struct DumpSpec {
    pub code: u32,
    pub addr: u64,
    pub params: Vec<u64>,
    pub tid: u32,
    pub ts: u32,
    pub mods: Vec<Mod>,
    pub arch: u16,
    pub os: [u32; 3],
}

impl Default for DumpSpec {
    fn default() -> Self {
        Self {
            code: 0xc000_0005,
            addr: 0x7ff6_0000_1234,
            params: vec![0, 0x10],
            tid: 4242,
            ts: 1_760_000_000,
            mods: Vec::new(),
            arch: 9,
            os: [10, 0, 22631],
        }
    }
}

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}

pub fn build(spec: &DumpSpec) -> Vec<u8> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut streams: Vec<(u32, u32, u32)> = Vec::new(); // type, size, rva
    let mut cursor = 32 + 12 * 3;
    let mut place = |kind: u32, buf: Vec<u8>| {
        streams.push((kind, buf.len() as u32, cursor as u32));
        cursor += buf.len();
        parts.push(buf);
        cursor
    };

    let mut ex = vec![0u8; 8 + 32 + 8 * 15 + 16];
    put(&mut ex, 0, &spec.tid.to_le_bytes());
    put(&mut ex, 8, &spec.code.to_le_bytes());
    put(&mut ex, 8 + 16, &spec.addr.to_le_bytes());
    put(&mut ex, 8 + 24, &(spec.params.len() as u32).to_le_bytes());
    for (i, p) in spec.params.iter().enumerate() {
        put(&mut ex, 8 + 32 + i * 8, &p.to_le_bytes());
    }
    let after_exception = place(6, ex);

    let names: Vec<Vec<u8>> = spec
        .mods
        .iter()
        .map(|m| {
            let text: Vec<u8> = m.name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let mut b = (text.len() as u32).to_le_bytes().to_vec();
            b.extend(text);
            b
        })
        .collect();
    let mut name_at = after_exception + 4 + spec.mods.len() * 108;
    let mut list = vec![0u8; 4 + spec.mods.len() * 108];
    put(&mut list, 0, &(spec.mods.len() as u32).to_le_bytes());
    for (i, m) in spec.mods.iter().enumerate() {
        put(&mut list, 4 + i * 108, &m.base.to_le_bytes());
        put(&mut list, 4 + i * 108 + 8, &m.size.to_le_bytes());
        put(&mut list, 4 + i * 108 + 20, &(name_at as u32).to_le_bytes());
        name_at += names[i].len();
    }
    list.extend(names.into_iter().flatten());
    place(4, list);

    let mut si = vec![0u8; 24];
    put(&mut si, 0, &spec.arch.to_le_bytes());
    put(&mut si, 8, &spec.os[0].to_le_bytes());
    put(&mut si, 12, &spec.os[1].to_le_bytes());
    put(&mut si, 16, &spec.os[2].to_le_bytes());
    place(7, si);

    let mut out = vec![0u8; 32];
    put(&mut out, 0, b"MDMP");
    put(&mut out, 8, &(streams.len() as u32).to_le_bytes());
    put(&mut out, 12, &32u32.to_le_bytes());
    put(&mut out, 20, &spec.ts.to_le_bytes());
    for (kind, size, rva) in &streams {
        out.extend(kind.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(rva.to_le_bytes());
    }
    out.extend(parts.into_iter().flatten());
    out
}
