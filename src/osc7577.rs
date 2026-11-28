use crate::path_util::is_absolute_any_platform;
use base64::Engine;

pub const OSC7577_TOKEN_ENV: &str = "OSC7577_TOKEN";
const MAX_SEQUENCE_BYTES: usize = 2048;
const MAX_ARGV_ELEMENTS: usize = 64;

#[derive(Debug, Clone)]
pub struct ProgramResumeSender {
    pub token: String,
    pub pid: u32,
    pub time: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Pure-Rust FIPS 180-4 SHA-256 hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let rem = (data.len() + 1) % 64;
    let pad_zeros = if rem <= 56 { 56 - rem } else { 120 - rem };
    let mut padded = Vec::with_capacity(data.len() + 1 + pad_zeros + 8);
    padded.extend_from_slice(data);
    padded.push(0x80);
    padded.resize(data.len() + 1 + pad_zeros, 0);
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut out = String::with_capacity(64);
    for word in state {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn is_reportable_text(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

fn is_reportable_command(argv: &[String], cwd: Option<&str>) -> bool {
    let Some(program) = argv.first() else {
        return false;
    };
    if argv.len() > MAX_ARGV_ELEMENTS {
        return false;
    }
    let is_bare_name =
        !program.is_empty() && !program.starts_with('-') && !program.contains(['/', '\\']);
    if !is_bare_name && !is_absolute_any_platform(program) {
        return false;
    }
    if let Some(dir) = cwd
        && (!is_absolute_any_platform(dir) || !is_reportable_text(dir))
    {
        return false;
    }
    argv.iter().all(|arg| is_reportable_text(arg))
}

fn encode_b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

fn format_report(pairs: &[String], sender: &ProgramResumeSender) -> String {
    let mut parts = Vec::with_capacity(pairs.len() + 2);
    parts.push(format!("pid={}", sender.pid));
    parts.push(format!("time={}", sender.time));
    parts.extend_from_slice(pairs);
    let body = parts.join(":");
    let mac = sha256_hex(format!("{body}:{}", sender.token).as_bytes());
    format!("\x1b]7577;{body}:mac={mac}\x1b\\")
}

/// Format an OSC 7577 Program Resume escape sequence.
pub fn format_osc7577_resume(
    argv: &[String],
    cwd: Option<&str>,
    sender: &ProgramResumeSender,
) -> Option<String> {
    if sender.token.is_empty() || !is_reportable_command(argv, cwd) {
        return None;
    }
    let encoded_argv = argv
        .iter()
        .map(|a| encode_b64(a))
        .collect::<Vec<_>>()
        .join(",");
    let mut pairs = vec![format!("argv={encoded_argv}")];
    if let Some(dir) = cwd {
        pairs.push(format!("cwd={}", encode_b64(dir)));
    }
    let sequence = format_report(&pairs, sender);
    (sequence.len() <= MAX_SEQUENCE_BYTES).then_some(sequence)
}

/// Format an OSC 7577 clear report when the user explicitly exits the program.
pub fn format_osc7577_clear(sender: &ProgramResumeSender) -> Option<String> {
    if sender.token.is_empty() {
        return None;
    }
    Some(format_report(&["clear=1".to_string()], sender))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_sender() -> ProgramResumeSender {
        ProgramResumeSender {
            token: "dummy-token-replace-me".to_string(),
            pid: 74877,
            time: 1795543200,
        }
    }

    #[test]
    fn matches_official_osc7577_spec_vectors() {
        let sender = spec_sender();
        let nvim = format_osc7577_resume(
            &[
                "nvim".to_string(),
                "-S".to_string(),
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim".to_string(),
            ],
            None,
            &sender,
        );
        assert_eq!(
            nvim.as_deref(),
            Some(
                "\x1b]7577;pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x1b\\"
            )
        );

        let lazygit = format_osc7577_resume(
            &["lazygit".to_string()],
            Some("/home/user/src/project"),
            &sender,
        );
        assert_eq!(
            lazygit.as_deref(),
            Some(
                "\x1b]7577;pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1\x1b\\"
            )
        );

        let wrapper = format_osc7577_resume(
            &[
                "resume-wrap".to_string(),
                "ssh".to_string(),
                "devbox".to_string(),
            ],
            None,
            &ProgramResumeSender {
                pid: 90412,
                ..sender.clone()
            },
        );
        assert_eq!(
            wrapper.as_deref(),
            Some(
                "\x1b]7577;pid=90412:time=1795543200:argv=cmVzdW1lLXdyYXA=,c3No,ZGV2Ym94:mac=e76149d0ba54a83570ffab0583867dacdfa23928ba9d18604f0badea88b62b65\x1b\\"
            )
        );

        let clear = format_osc7577_clear(&sender);
        assert_eq!(
            clear.as_deref(),
            Some(
                "\x1b]7577;pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93\x1b\\"
            )
        );
    }

    #[test]
    fn rejects_unreportable_commands_and_empty_tokens() {
        let sender = spec_sender();
        assert!(format_osc7577_resume(&[], None, &sender).is_none());
        assert!(format_osc7577_resume(&["./coord".to_string()], None, &sender).is_none());
        assert!(format_osc7577_resume(&["-coord".to_string()], None, &sender).is_none());
        assert!(
            format_osc7577_resume(&["coord".to_string(), "a\nb".to_string()], None, &sender)
                .is_none()
        );
        assert!(format_osc7577_resume(&["coord".to_string()], Some("relative"), &sender).is_none());
        assert!(
            format_osc7577_resume(
                &["coord".to_string()],
                None,
                &ProgramResumeSender {
                    token: String::new(),
                    ..sender
                }
            )
            .is_none()
        );
    }
}
