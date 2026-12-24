//! Sound for models that hear (AI-018): what a model takes ([`Hearing`]) and a recording ready to be sent
//! ([`Sound`]). The layers above agree on one form, 16 kHz mono 16-bit WAV, which every provider that
//! takes sound reads.

use crate::errors::AdapterError;

/// Samples a second.
pub const SAMPLE_RATE: u32 = 16_000;
const BYTES_PER_SECOND: u32 = SAMPLE_RATE * 2;
const HEADER: usize = 44;

/// How much sound the case's model takes in one question.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hearing {
    /// Seconds, over all recordings of the question.
    pub max_s: f64,
}

/// A recording as a model gets it: its samples and nothing else of the file it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sound {
    label: String,
    wav: Vec<u8>,
}

impl Sound {
    /// Takes the samples of a 16 kHz mono 16-bit WAV file and puts them under a header of its own, so
    /// nothing else that the file says goes along.
    pub fn read(label: impl Into<String>, file: &[u8]) -> Result<Self, AdapterError> {
        let label = label.into();
        let Some(samples) = samples(file) else {
            return Err(AdapterError::invalid_input(format!(
                "{label} is not a 16 kHz mono recording; media_watch makes one"
            )));
        };
        Ok(Self { label, wav: wav(samples) })
    }

    /// The name the prompt uses for it.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The WAV file.
    pub fn data(&self) -> &[u8] {
        &self.wav
    }

    pub fn seconds(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)] // far below 2^52
        let bytes = (self.wav.len() - HEADER) as f64;
        bytes / f64::from(BYTES_PER_SECOND)
    }
}

fn u32_at(file: &[u8], at: usize) -> Option<u32> {
    file.get(at..at + 4)?.try_into().ok().map(u32::from_le_bytes)
}

fn u16_at(file: &[u8], at: usize) -> Option<u16> {
    file.get(at..at + 2)?.try_into().ok().map(u16::from_le_bytes)
}

/// The samples of a WAV file in the one form taken. A file that ends early gives what is there.
fn samples(file: &[u8]) -> Option<&[u8]> {
    if file.get(..4)? != b"RIFF" || file.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut at, mut fits) = (12, false);
    loop {
        let (name, size) = (file.get(at..at + 4)?, usize::try_from(u32_at(file, at + 4)?).ok()?);
        let body = at + 8;
        if name == b"fmt " {
            fits = u16_at(file, body)? == 1
                && u16_at(file, body + 2)? == 1
                && u32_at(file, body + 4)? == SAMPLE_RATE
                && u16_at(file, body + 14)? == 16;
        } else if name == b"data" {
            let samples = file.get(body..file.len().min(body.checked_add(size)?))?;
            let whole = samples.len() / 2 * 2;
            return (fits && whole > 0).then_some(&samples[..whole]);
        }
        at = body.checked_add(size)?.checked_add(size % 2)?;
    }
}

fn wav(samples: &[u8]) -> Vec<u8> {
    let size = u32::try_from(samples.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(HEADER + samples.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&size.saturating_add(36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&BYTES_PER_SECOND.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(samples);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai018_only_the_samples_of_a_recording_are_kept() {
        let plain = wav(&[7; 32_000]);
        let sound = Sound::read("S-1", &plain).unwrap();
        assert_eq!((sound.label(), sound.data(), sound.seconds()), ("S-1", plain.as_slice(), 1.0));

        // A note about the file, of odd length, before the samples, and another after them.
        let mut noted = plain[..36].to_vec();
        noted.extend_from_slice(b"LIST\x05\0\0\0GPS 1\0");
        noted.extend_from_slice(&plain[36..]);
        noted.extend_from_slice(b"LIST\x04\0\0\0home");
        assert_eq!(Sound::read("S-1", &noted).unwrap(), sound);
    }

    #[test]
    fn ai018_other_files_are_refused() {
        let good = wav(&[0; 64]);
        let changed = |at: usize, byte: u8| {
            let mut file = good.clone();
            file[at] = byte;
            file
        };
        let mut endless = good[..12].to_vec();
        endless.extend_from_slice(b"junk\xff\xff\xff\xff");
        for bad in [
            Vec::new(),
            b"RIFF".to_vec(),
            changed(0, b'X'),
            changed(20, 3),  // floating point
            changed(22, 2),  // stereo
            changed(24, 0),  // another sample rate
            changed(34, 24), // 24 bits
            good[..44].to_vec(),
            endless,
        ] {
            assert!(Sound::read("S-1", &bad).is_err());
        }
    }
}
