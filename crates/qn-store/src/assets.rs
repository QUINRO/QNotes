//! Content-addressed asset names: `<sha256 hex>.<ext>`.

use sha2::{Digest, Sha256};

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

pub fn asset_name(hash: &str, ext: &str) -> String {
    format!("{hash}.{ext}")
}

/// Splits and validates a stored asset name. Anything that could escape the asset folder is rejected.
pub fn parse_asset_name(name: &str) -> Option<(&str, &str)> {
    let (hash, ext) = name.split_once('.')?;
    let hash_ok = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let ext_ok = (1..=5).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    (hash_ok && ext_ok).then_some((hash, ext))
}

/// Lower-case extension of a legacy asset file name, limited to what the importer accepts.
pub fn legacy_extension(name: &str) -> Option<&'static str> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "gif" => Some("gif"),
        "webp" => Some("webp"),
        "bmp" => Some("bmp"),
        "pdf" => Some("pdf"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard_vector() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn names_are_validated() {
        let h = sha256_hex(b"x");
        assert!(parse_asset_name(&asset_name(&h, "png")).is_some());
        for bad in ["../x.png", "abc.png", &format!("{h}.PNG"), &format!("{h}."), &format!("{h}.p/g"), &format!("{}.png", h.to_uppercase())] {
            assert!(parse_asset_name(bad).is_none(), "{bad}");
        }
    }
}
