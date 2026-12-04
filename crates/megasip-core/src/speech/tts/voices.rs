//! Kokoro's voices: `voices-v1.0.bin` is a numpy `.npz` (a zip of `.npy` arrays), one
//! array per voice, each 510 x 1 x 256 float32: a style vector for every phoneme count.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// Rows per voice (the longest phoneme string Kokoro takes) and the style width.
pub const ROWS: usize = 510;
pub const STYLE: usize = 256;

/// A voice MegaSIP offers: English only, as misaki (the phonemizer) speaks only English.
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// "US" or "UK" English.
    pub accent: &'static str,
    pub female: bool,
}

macro_rules! v {
    ($id:literal, $name:literal) => {
        VoiceInfo {
            id: $id,
            name: $name,
            accent: if $id.as_bytes()[0] == b'a' {
                "US"
            } else {
                "UK"
            },
            female: $id.as_bytes()[1] == b'f',
        }
    };
}

pub const VOICES: &[VoiceInfo] = &[
    v!("af_heart", "Heart"),
    v!("af_alloy", "Alloy"),
    v!("af_aoede", "Aoede"),
    v!("af_bella", "Bella"),
    v!("af_jessica", "Jessica"),
    v!("af_kore", "Kore"),
    v!("af_nicole", "Nicole"),
    v!("af_nova", "Nova"),
    v!("af_river", "River"),
    v!("af_sarah", "Sarah"),
    v!("af_sky", "Sky"),
    v!("am_adam", "Adam"),
    v!("am_echo", "Echo"),
    v!("am_eric", "Eric"),
    v!("am_fenrir", "Fenrir"),
    v!("am_liam", "Liam"),
    v!("am_michael", "Michael"),
    v!("am_onyx", "Onyx"),
    v!("am_puck", "Puck"),
    v!("am_santa", "Santa"),
    v!("bf_alice", "Alice"),
    v!("bf_emma", "Emma"),
    v!("bf_isabella", "Isabella"),
    v!("bf_lily", "Lily"),
    v!("bm_daniel", "Daniel"),
    v!("bm_fable", "Fable"),
    v!("bm_george", "George"),
    v!("bm_lewis", "Lewis"),
];

pub const DEFAULT_VOICE: &str = "af_heart";

pub fn find(id: &str) -> Option<&'static VoiceInfo> {
    VOICES.iter().find(|v| v.id == id)
}

/// The offered voices, loaded.
pub struct Voices {
    styles: BTreeMap<&'static str, Vec<f32>>,
}

impl Voices {
    pub fn load(path: &Path) -> Result<Voices, String> {
        let f = std::fs::File::open(path)
            .map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
        let mut z = zip::ZipArchive::new(f)
            .map_err(|e| format!("{} isn't a voices file: {e}", path.display()))?;
        let mut styles = BTreeMap::new();
        for v in VOICES {
            let mut e = match z.by_name(&format!("{}.npy", v.id)) {
                Ok(e) => e,
                Err(_) => continue,
            };
            let mut b = Vec::new();
            e.read_to_end(&mut b).map_err(|e| e.to_string())?;
            styles.insert(v.id, parse_npy(&b).map_err(|e| format!("{}: {e}", v.id))?);
        }
        if styles.is_empty() {
            return Err(format!(
                "{} holds none of the English voices",
                path.display()
            ));
        }
        Ok(Voices { styles })
    }

    pub fn has(&self, id: &str) -> bool {
        self.styles.contains_key(id)
    }

    /// The style for `tokens` phonemes: row tokens - 1, as Kokoro's reference code uses.
    pub fn style(&self, id: &str, tokens: usize) -> Option<&[f32]> {
        let s = self.styles.get(id)?;
        let row = tokens.clamp(1, ROWS) - 1;
        s.get(row * STYLE..(row + 1) * STYLE)
    }
}

/// A little-endian float32 `.npy` of ROWS x 1 x STYLE.
fn parse_npy(b: &[u8]) -> Result<Vec<f32>, String> {
    if b.len() < 10 || &b[..6] != b"\x93NUMPY" {
        return Err("not a .npy array".into());
    }
    let (hl, start) = match b[6] {
        1 => (u16::from_le_bytes([b[8], b[9]]) as usize, 10),
        _ if b.len() >= 12 => (u32::from_le_bytes([b[8], b[9], b[10], b[11]]) as usize, 12),
        _ => return Err("truncated .npy header".into()),
    };
    let header = b
        .get(start..start + hl)
        .and_then(|h| std::str::from_utf8(h).ok())
        .ok_or("bad .npy header")?;
    if !header.contains("'<f4'") || header.contains("'fortran_order': True") {
        return Err(format!("unexpected array type: {header}"));
    }
    let data = &b[start + hl..];
    if data.len() != ROWS * STYLE * 4 {
        return Err(format!(
            "expected {} floats, found {}",
            ROWS * STYLE,
            data.len() / 4
        ));
    }
    Ok(data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn npy(values: &[f32]) -> Vec<u8> {
        let mut header =
            "{'descr': '<f4', 'fortran_order': False, 'shape': (510, 1, 256), }".to_string();
        while !(10 + header.len() + 1).is_multiple_of(64) {
            header.push(' ');
        }
        header.push('\n');
        let mut b = b"\x93NUMPY\x01\x00".to_vec();
        b.extend_from_slice(&(header.len() as u16).to_le_bytes());
        b.extend_from_slice(header.as_bytes());
        for v in values {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b
    }

    #[test]
    fn reads_npy_and_picks_rows() {
        let vals: Vec<f32> = (0..ROWS * STYLE).map(|i| (i / STYLE) as f32).collect();
        let parsed = parse_npy(&npy(&vals)).unwrap();
        let v = Voices {
            styles: [("af_heart", parsed)].into_iter().collect(),
        };
        assert_eq!(v.style("af_heart", 1).unwrap()[0], 0.0);
        assert_eq!(v.style("af_heart", 12).unwrap()[255], 11.0);
        assert_eq!(v.style("af_heart", 9999).unwrap()[0], 509.0);
        assert!(v.style("bm_lewis", 3).is_none());
        assert!(parse_npy(b"nope").is_err());
    }

    #[test]
    fn voice_list() {
        assert!(find(DEFAULT_VOICE).is_some());
        assert_eq!(VOICES.len(), 28);
        assert_eq!(find("bm_george").unwrap().accent, "UK");
        assert!(!find("am_adam").unwrap().female);
    }
}
