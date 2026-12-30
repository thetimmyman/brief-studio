use base64::{engine::general_purpose::STANDARD, write::EncoderWriter};
use std::io::{self, Write};

pub const RATE: usize = 24_000;

pub fn note_indices(starts: &[f64], seconds: f64, notes: &[f64]) -> Vec<Vec<usize>> {
    let mut groups = vec![Vec::new(); starts.len()];
    if starts.is_empty() {
        return groups;
    }
    let end = seconds + 0.01;
    // Imported timelines are sorted. Preserve historical overlapping chapters
    // in script-only drafts, which have no media validation step.
    let sorted = starts.is_sorted() && starts.last().is_some_and(|s| *s <= end);
    for (index, &at) in notes.iter().enumerate() {
        if sorted {
            if at < end {
                let slot = starts[1..].partition_point(|&start| start <= at);
                groups[slot].push(index);
            }
        } else {
            for (i, &start) in starts.iter().enumerate() {
                if (i == 0 || at >= start) && at < *starts.get(i + 1).unwrap_or(&end) {
                    groups[i].push(index);
                }
            }
        }
    }
    groups
}

pub fn intervals(
    starts: &[f64],
    seconds: f64,
    frames: Option<usize>,
) -> Result<Vec<usize>, &'static str> {
    const SPLIT: &str = "Split long chapters before bringing in media";
    if starts.is_empty()
        || starts.len() > 60
        || !seconds.is_finite()
        || seconds + 0.45 * starts.len() as f64 > 600.0
    {
        return Err(SPLIT);
    }
    let sample = |value: f64| (value * RATE as f64).round_ties_even() as usize;
    let mut marks: Vec<_> = starts.iter().copied().map(sample).collect();
    marks[0] = 0;
    let expected = sample(seconds);
    marks.push(expected);
    if marks
        .windows(2)
        .any(|pair| pair[1] <= pair[0] || pair[1] - pair[0] > 180 * RATE)
    {
        return Err(SPLIT);
    }
    if let Some(actual) = frames {
        if actual.abs_diff(expected) > RATE / 4 {
            return Err("Movie and soundtrack duration differ");
        }
        let last = starts.len();
        if actual <= marks[last - 1] || actual - marks[last - 1] > 180 * RATE {
            return Err("Check the final cue.");
        }
        marks[last] = actual;
    }
    Ok(marks)
}

// Feed the header and the borrowed sample range to the same encoder. The
// partial base64 quantum at the end of the header continues into the audio.
pub fn soundtrack(pcm: &[u8], first: usize, last: usize) -> io::Result<String> {
    if last <= first || last > pcm.len() / 2 || last - first > 180 * RATE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Check the final cue.",
        ));
    }
    let samples = &pcm[2 * first..2 * last];
    let length = samples.len() as u32;
    let mut out = Vec::with_capacity(22 + (44 + samples.len()).div_ceil(3) * 4);
    out.extend_from_slice(b"data:audio/wav;base64,");
    let mut wav = EncoderWriter::new(out, &STANDARD);
    wav.write_all(b"RIFF")?;
    wav.write_all(&(36 + length).to_le_bytes())?;
    wav.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    wav.write_all(&(RATE as u32).to_le_bytes())?;
    wav.write_all(&(2 * RATE as u32).to_le_bytes())?;
    wav.write_all(b"\x02\0\x10\0data")?;
    wav.write_all(&length.to_le_bytes())?;
    wav.write_all(samples)?;
    String::from_utf8(wav.finish()?).map_err(io::Error::other)
}
