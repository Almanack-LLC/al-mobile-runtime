// Minimal WebAssembly custom-section scanner shared by build.rs and
// tests/boot_assets.rs (design D1, task 4.6).
//
// Strictly validates ULEB32 section/name lengths (including the 5th byte's
// upper bits) and bounds custom-section name decoding to the section payload.

/// Reads a canonical-width unsigned LEB128 32-bit integer from `bytes` at
/// `*pos`. Rejects encodings longer than 5 bytes or with high bits set in the
/// 5th byte (only the low 4 bits fit in a `u32`).
pub fn read_uleb32(bytes: &[u8], pos: &mut usize) -> Result<u32, &'static str> {
    let mut val = 0u32;
    let mut shift = 0u32;
    loop {
        if *pos >= bytes.len() {
            return Err("truncated wasm ULEB128");
        }
        let b = bytes[*pos];
        *pos += 1;
        if shift == 28 {
            if b & 0x80 != 0 {
                return Err("wasm ULEB32 exceeds 5 bytes");
            }
            if b > 0x0f {
                return Err("wasm ULEB32 overflow");
            }
        }
        val |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
    }
}

/// Returns the payload of the first custom section named `want_name`,
/// matching `WebAssembly.Module.customSections(module, want_name)[0]`.
pub fn find_custom_section<'a>(wasm: &'a [u8], want_name: &str) -> Result<Option<&'a [u8]>, &'static str> {
    if wasm.len() < 8 || &wasm[..8] != b"\0asm\x01\x00\x00\x00" {
        return Err("invalid wasm header");
    }
    let mut pos = 8;
    while pos < wasm.len() {
        let id = wasm[pos];
        pos += 1;
        let len = read_uleb32(wasm, &mut pos)? as usize;
        let end = pos.checked_add(len).filter(|&e| e <= wasm.len()).ok_or("truncated wasm section")?;
        let payload = &wasm[pos..end];
        if id == 0 {
            let mut inner = 0;
            let name_len = read_uleb32(payload, &mut inner)? as usize;
            let name_end = inner
                .checked_add(name_len)
                .filter(|&e| e <= payload.len())
                .ok_or("truncated custom section name")?;
            let name = std::str::from_utf8(&payload[inner..name_end]).map_err(|_| "non-utf8 custom section name")?;
            if name == want_name {
                return Ok(Some(&payload[name_end..]));
            }
        }
        pos = end;
    }
    Ok(None)
}
