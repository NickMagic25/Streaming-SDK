//! The player itself, run as a child on local clips: streams the direct path
//! does not take must play through the copy path, or end with exit 3 when
//! zero-copy is required.
//!
//! ZEROCOPY_CLIPS names a directory holding the 1440p120-8 and 1440p120-10
//! length-prefixed HEVC clips. Without it the test is skipped.

use super::{Outcome, SKIP};
use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// Set in the child, which runs the player's command line.
pub const PLAY: &str = "ZEROCOPY_TEST_PLAY";
const FRAMES: usize = 90;

pub fn child() -> ExitCode {
    let data = PathBuf::from(env::var_os(PLAY).expect("child directory"));
    let app = streaming_client::Application::new("Zero-copy test", "zerocopy-test");
    match app.initialize_with_paths(streaming_client::ApplicationPaths {
        private_data: Some(data.join("data")),
        bundled_plugins: Some(data.join("plugins")),
    }) {
        Ok(client) => client.main(),
        Err(e) => {
            println!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// The first `FRAMES` access units.
fn units(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut at = 0;
    let mut units = Vec::new();
    while units.len() < FRAMES && at + 4 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let unit = bytes.get(at + 4..at + 4 + len).ok_or("truncated clip")?;
        units.push(unit.to_vec());
        at += 4 + len;
    }
    Ok(units)
}

fn write(path: &Path, units: &[Vec<u8>]) -> Result<(), String> {
    let mut bytes = Vec::new();
    for unit in units {
        bytes.extend((unit.len() as u32).to_be_bytes());
        bytes.extend_from_slice(unit);
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

fn ue(bits: &[u8], at: &mut usize) -> u32 {
    let mut zeros = 0;
    while bits[*at] == 0 {
        zeros += 1;
        *at += 1;
    }
    let mut value = 0;
    for _ in 0..=zeros {
        value = value << 1 | u32::from(bits[*at]);
        *at += 1;
    }
    value - 1
}

fn put_ue(bits: &mut Vec<u8>, value: u32) {
    let code = value + 1;
    let width = 32 - code.leading_zeros();
    bits.extend(std::iter::repeat_n(0, width as usize - 1));
    bits.extend((0..width).rev().map(|i| (code >> i & 1) as u8));
}

/// An HEVC SPS with a conformance window that crops two columns on the left.
fn crop_sps(nal: &[u8]) -> Result<Vec<u8>, String> {
    let mut rbsp = Vec::new();
    let mut zeros = 0;
    for &byte in &nal[2..] {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        rbsp.push(byte);
    }
    let bits: Vec<u8> = rbsp
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1))
        .collect();
    if rbsp[0] >> 1 & 7 != 0 {
        return Err("clip has temporal sub-layers".into());
    }
    // VPS id, sub-layers, nesting, then a 96-bit profile_tier_level.
    let mut at = 8 + 96;
    ue(&bits, &mut at); // SPS id
    if ue(&bits, &mut at) != 1 {
        return Err("clip is not 4:2:0".into());
    }
    ue(&bits, &mut at); // width
    ue(&bits, &mut at); // height
    let mut out = bits[..at].to_vec();
    if bits[at] != 0 {
        return Err("clip is cropped already".into());
    }
    out.push(1);
    for offset in [1, 0, 0, 0] {
        put_ue(&mut out, offset);
    }
    let stop = bits.iter().rposition(|&b| b == 1).ok_or("no stop bit")?;
    out.extend_from_slice(&bits[at + 1..=stop]);
    out.resize(out.len().next_multiple_of(8), 0);
    let mut cropped = nal[..2].to_vec();
    let mut zeros = 0;
    for byte in out
        .chunks(8)
        .map(|c| c.iter().fold(0, |b, &bit| b << 1 | bit))
    {
        if zeros >= 2 && byte <= 3 {
            cropped.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        cropped.push(byte);
    }
    Ok(cropped)
}

/// Every SPS of an Annex B access unit, cropped.
fn crop(unit: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let starts: Vec<usize> = (0..unit.len().saturating_sub(3))
        .filter(|&i| unit[i..i + 3] == [0, 0, 1])
        .map(|i| i + 3)
        .collect();
    let mut out = unit[..starts.first().map_or(unit.len(), |s| s - 3)].to_vec();
    let mut changed = 0;
    for (i, &start) in starts.iter().enumerate() {
        let mut end = starts.get(i + 1).map_or(unit.len(), |s| s - 3);
        // Zeros before the next start code are not part of this unit.
        let stop = end;
        while end > start && unit[end - 1] == 0 {
            end -= 1;
        }
        out.extend([0, 0, 1]);
        if unit[start] >> 1 & 0x3f == 33 {
            out.extend(crop_sps(&unit[start..end])?);
            changed += 1;
        } else {
            out.extend_from_slice(&unit[start..end]);
        }
        out.extend_from_slice(&unit[end..stop]);
    }
    Ok((out, changed))
}

struct Run {
    code: Option<i32>,
    text: String,
}

impl Run {
    fn lines(&self, part: &str) -> Vec<&str> {
        self.text.lines().filter(|l| l.contains(part)).collect()
    }
    /// A `name=<n>` field of the closing line.
    fn closed(&self, name: &str) -> Option<u64> {
        let line = *self.lines("[zerocopy] closed ").first()?;
        line.split_whitespace()
            .find_map(|w| w.strip_prefix(name)?.strip_prefix('=')?.parse().ok())
    }
    fn tail(&self) -> String {
        let lines: Vec<&str> = self.text.lines().collect();
        lines[lines.len().saturating_sub(6)..].join(" / ")
    }
}

fn play(dir: &Path, clip: &Path, profile: &str, zero_copy: &str) -> Result<Run, String> {
    let out = Command::new(env::current_exe().map_err(|e| e.to_string())?)
        .arg("video-fixture")
        .arg(clip)
        .args(["--mode=2560x1440x120", "--decoder=hardware"])
        .arg(format!("--profile={profile}"))
        .env(PLAY, dir)
        .env("STREAMING_SDL_ZEROCOPY", zero_copy)
        .output()
        .map_err(|e| format!("run the player: {e}"))?;
    Ok(Run {
        code: out.status.code(),
        text: String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr),
    })
}

/// A stream the direct path refuses: it plays, with one line for the whole run.
fn copied(name: &str, run: &Run, reasons: &[&str]) -> Result<String, String> {
    let lines = run.lines("[zerocopy] fallback ");
    if run.code != Some(0) {
        return Err(format!("{name}: exit {:?}: {}", run.code, run.tail()));
    }
    let reason = lines
        .first()
        .and_then(|l| l.split_once("reason=")?.1.split_whitespace().next());
    if lines.len() != 1 || !reason.is_some_and(|r| reasons.contains(&r)) {
        return Err(format!(
            "{name}: want one fallback line with reason {reasons:?}, got {lines:?}"
        ));
    }
    if run.lines("[zerocopy] closed ").len() == 1
        && (run.closed("drawn") != Some(0) || run.closed("live") != Some(0))
    {
        return Err(format!("{name}: {}", run.lines("[zerocopy] closed ")[0]));
    }
    Ok(format!("{name}=copied(reason={})", reason.unwrap()))
}

/// The same stream with `require`.
fn required(name: &str, run: &Run) -> Result<String, String> {
    if run.code != Some(3) || run.lines("zero-copy required: ").is_empty() {
        return Err(format!(
            "{name} require: exit {:?}, want 3 with `zero-copy required:`: {}",
            run.code,
            run.tail()
        ));
    }
    Ok("require=3".into())
}

pub fn fallback() -> Outcome {
    let Some(clips) = env::var_os("ZEROCOPY_CLIPS").map(PathBuf::from) else {
        return Err(format!("{SKIP}set ZEROCOPY_CLIPS to the clip directory"));
    };
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let eight = units(&clips.join("1440p120-8.h265au"))?;
    let ten = units(&clips.join("1440p120-10.h265au"))?;
    let mut changed = 0;
    let cropped = eight
        .iter()
        .map(|unit| {
            crop(unit).map(|(unit, n)| {
                changed += n;
                unit
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if changed == 0 {
        return Err("found no SPS to crop".into());
    }
    let [plain_path, ten_path, cropped_path] =
        ["plain", "ten", "cropped"].map(|n| dir.path().join(n));
    write(&plain_path, &eight)?;
    write(&ten_path, &ten)?;
    write(&cropped_path, &cropped)?;

    let mut detail = Vec::new();
    // The control: the unchanged 8-bit clip goes direct from start to end.
    let run = play(dir.path(), &plain_path, "hevc", "require")?;
    let drawn = run.closed("drawn");
    if run.code != Some(0)
        || run.lines("[zerocopy] enabled ").len() != 1
        || !run.lines("[zerocopy] fallback ").is_empty()
        || drawn.is_none_or(|n| n == 0)
        || run.closed("imported") != drawn
        || run.closed("live") != Some(0)
        || run.closed("owners_created") != run.closed("owners_destroyed")
    {
        return Err(format!(
            "8-bit require: exit {:?}: {}",
            run.code,
            run.tail()
        ));
    }
    detail.push(format!(
        "8bit=direct(drawn={}/{FRAMES} live=0)",
        drawn.unwrap()
    ));

    for (name, path, profile, reasons) in [
        ("10bit", &ten_path, "hevc10", &["format", "metadata"][..]),
        ("cropped", &cropped_path, "hevc", &["metadata"][..]),
    ] {
        detail.push(copied(
            name,
            &play(dir.path(), path, profile, "1")?,
            reasons,
        )?);
        detail.push(required(
            name,
            &play(dir.path(), path, profile, "require")?,
        )?);
    }
    Ok(detail.join(" "))
}
