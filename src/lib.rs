use anyhow::Result;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const ALPN: &[u8] = b"osc-music/0";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum WaveformType {
    Sine,
    Square,
    Sawtooth,
    Triangle,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ADSREnvelope {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum InstrumentPatch {
    Custom {
        name: &'static str,
        waveform: WaveformType,
        adsr: ADSREnvelope,
    },
    #[cfg(feature = "soundfont")]
    SoundFont {
        name: &'static str,
        preset: usize,
    },
}

impl InstrumentPatch {
    pub fn name(&self) -> &str {
        match self {
            InstrumentPatch::Custom { name, .. } => name,
            #[cfg(feature = "soundfont")]
            InstrumentPatch::SoundFont { name, .. } => name,
        }
    }

    pub const PIANO: Self = Self::Custom {
        name: "Piano (Synth)",
        waveform: WaveformType::Sawtooth,
        adsr: ADSREnvelope {
            attack: 0.01,
            decay: 0.3,
            sustain: 0.3,
            release: 0.2,
        },
    };

    pub const ORGAN: Self = Self::Custom {
        name: "Organ (Synth)",
        waveform: WaveformType::Sine,
        adsr: ADSREnvelope {
            attack: 0.1,
            decay: 0.0,
            sustain: 1.0,
            release: 0.05,
        },
    };

    pub const STRINGS: Self = Self::Custom {
        name: "Strings (Synth)",
        waveform: WaveformType::Sawtooth,
        adsr: ADSREnvelope {
            attack: 0.4,
            decay: 0.1,
            sustain: 0.9,
            release: 0.5,
        },
    };

    pub const BASS: Self = Self::Custom {
        name: "Bass (Synth)",
        waveform: WaveformType::Square,
        adsr: ADSREnvelope {
            attack: 0.01,
            decay: 0.2,
            sustain: 0.6,
            release: 0.15,
        },
    };

    pub fn from_index(index: usize) -> Self {
        match index {
            #[cfg(not(feature = "soundfont"))]
            0 => Self::PIANO,
            #[cfg(not(feature = "soundfont"))]
            1 => Self::ORGAN,
            #[cfg(not(feature = "soundfont"))]
            2 => Self::STRINGS,
            #[cfg(not(feature = "soundfont"))]
            3 => Self::BASS,

            #[cfg(feature = "soundfont")]
            0 => Self::SoundFont {
                name: "Violin (SF2)",
                preset: 40,
            },
            #[cfg(feature = "soundfont")]
            1 => Self::SoundFont {
                name: "Trumpet (SF2)",
                preset: 56,
            },
            #[cfg(feature = "soundfont")]
            2 => Self::SoundFont {
                name: "Flute (SF2)",
                preset: 73,
            },
            #[cfg(feature = "soundfont")]
            3 => Self::SoundFont {
                name: "Marimba (SF2)",
                preset: 12,
            },
            #[cfg(feature = "soundfont")]
            4 => Self::SoundFont {
                name: "Grand Piano (SF2)",
                preset: 0,
            },
            #[cfg(feature = "soundfont")]
            5 => Self::SoundFont {
                name: "Electric Piano (SF2)",
                preset: 4,
            },
            #[cfg(feature = "soundfont")]
            6 => Self::SoundFont {
                name: "Acoustic Guitar (SF2)",
                preset: 24,
            },
            #[cfg(feature = "soundfont")]
            7 => Self::SoundFont {
                name: "Acoustic Bass (SF2)",
                preset: 32,
            },

            #[cfg(not(feature = "soundfont"))]
            4..=7 => {
                eprintln!(
                    "SoundFont instruments not available (build with --features soundfont)"
                );
                Self::PIANO
            }

            _ => Self::PIANO,
        }
    }

    pub fn to_index(&self) -> i32 {
        match self {
            InstrumentPatch::Custom { name, .. } => match *name {
                "Piano (Synth)" => 0,
                "Organ (Synth)" => 1,
                "Strings (Synth)" => 2,
                "Bass (Synth)" => 3,
                _ => 0,
            },
            #[cfg(feature = "soundfont")]
            InstrumentPatch::SoundFont { preset, .. } => match *preset {
                40 => 0,  // Violin
                56 => 1,  // Trumpet
                73 => 2,  // Flute
                12 => 3,  // Marimba
                0 => 4,   // Grand Piano
                4 => 5,   // Electric Piano
                24 => 6,  // Guitar
                32 => 7,  // Bass
                _ => 0,
            },
        }
    }
}

// Custom ticket type
#[derive(Debug, Serialize, Deserialize)]
pub struct OscTicket {
    pub node_addr: EndpointAddr,
}

impl OscTicket {
    pub fn new(node_addr: EndpointAddr) -> Self {
        Self { node_addr }
    }

    pub fn to_string(&self) -> Result<String> {
        let json = serde_json::to_string(self)?;
        Ok(base64_simd::STANDARD.encode_to_string(json))
    }

    pub fn from_string(s: &str) -> Result<Self> {
        let json = base64_simd::STANDARD.decode_to_vec(s)?;
        let ticket: OscTicket = serde_json::from_slice(&json)?;
        Ok(ticket)
    }
}

// Convert MIDI note number to frequency in Hz
pub fn midi_note_to_frequency(note: i32) -> f32 {
    440.0 * 2.0_f32.powf((note - 69) as f32 / 12.0)
}

// Custom Synthesizer (for instruments 1-4)
use rodio::Source;
use std::sync::{Arc, Mutex};

pub struct Synthesizer {
    freq: f32,
    patch: InstrumentPatch,
    current_sample: usize,
    sample_rate: u32,
    note_released: bool,
    release_start_sample: usize,
}

impl Synthesizer {
    pub fn new(freq: f32, patch: InstrumentPatch, sample_rate: u32) -> Self {
        Self {
            freq,
            patch,
            current_sample: 0,
            sample_rate,
            note_released: false,
            release_start_sample: 0,
        }
    }

    pub fn release(&mut self) {
        if !self.note_released {
            self.note_released = true;
            self.release_start_sample = self.current_sample;
        }
    }

    fn generate_waveform(&self, t: f32) -> f32 {
        let waveform = match self.patch {
            InstrumentPatch::Custom { waveform, .. } => waveform,
            #[cfg(feature = "soundfont")]
            InstrumentPatch::SoundFont { .. } => return 0.0,
        };

        let phase = t * self.freq * 2.0 * std::f32::consts::PI;

        match waveform {
                WaveformType::Sine => phase.sin(),
                WaveformType::Square => {
                    if phase.sin() >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                WaveformType::Sawtooth => {
                    2.0 * (phase / (2.0 * std::f32::consts::PI)
                        - (phase / (2.0 * std::f32::consts::PI) + 0.5).floor())
                }
                WaveformType::Triangle => {
                    let saw = 2.0
                        * (phase / (2.0 * std::f32::consts::PI)
                            - (phase / (2.0 * std::f32::consts::PI) + 0.5).floor());
                    2.0 * (saw.abs() - 0.5)
                }
            }
    }

    fn calculate_envelope(&self) -> f32 {
        let adsr = match self.patch {
            InstrumentPatch::Custom { adsr, .. } => adsr,
            #[cfg(feature = "soundfont")]
            InstrumentPatch::SoundFont { .. } => return 1.0,
        };

        let sample_rate = self.sample_rate as f32;

        if !self.note_released {
                let attack_samples = (adsr.attack * sample_rate).max(1.0) as usize;
                let decay_samples = (adsr.decay * sample_rate) as usize;

                if self.current_sample < attack_samples {
                    if attack_samples == 1 {
                        1.0
                    } else {
                        self.current_sample as f32 / attack_samples as f32
                    }
                } else if decay_samples > 0 && self.current_sample < attack_samples + decay_samples
                {
                    let decay_progress =
                        (self.current_sample - attack_samples) as f32 / decay_samples as f32;
                    1.0 - (1.0 - adsr.sustain) * decay_progress
                } else {
                    adsr.sustain
                }
            } else {
                let release_samples = (adsr.release * sample_rate).max(1.0) as usize;
                let samples_since_release = self.current_sample - self.release_start_sample;

                if samples_since_release >= release_samples {
                    return 0.0;
                }

                let release_start_level = adsr.sustain;
                let release_progress = samples_since_release as f32 / release_samples as f32;
                release_start_level * (1.0 - release_progress)
            }
    }
}

impl Iterator for Synthesizer {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let envelope = self.calculate_envelope();

        if self.note_released && envelope == 0.0 {
            return None;
        }

        let t = self.current_sample as f32 / self.sample_rate as f32;
        let waveform = self.generate_waveform(t);

        self.current_sample += 1;

        Some(waveform * envelope * 0.3)
    }
}

impl Source for Synthesizer {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub struct SynthAdapter {
    pub synth: Arc<Mutex<Synthesizer>>,
    pub sample_rate: u32,
}

impl SynthAdapter {
    pub fn new(synth: Arc<Mutex<Synthesizer>>, sample_rate: u32) -> Self {
        Self {
            synth,
            sample_rate,
        }
    }
}

impl Iterator for SynthAdapter {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        self.synth.lock().unwrap().next()
    }
}

impl Source for SynthAdapter {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}


// MIDI Protocol Support

pub const PROTO_MIDI: u8 = 0x01;

#[derive(Debug, Clone, Copy)]
pub enum MidiEvent {
    NoteOn { note: u8, velocity: u8 },
    NoteOff { note: u8 },
}

/// Frame a MIDI message with protocol byte and length prefix
pub fn frame(proto: u8, payload: &[u8]) -> Vec<u8> {
    let len = payload.len() as u16;
    let mut framed = Vec::with_capacity(3 + payload.len());
    framed.push(proto);
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(payload);
    framed
}

/// Try to unframe a message from a buffer
/// Returns (protocol, payload, bytes_consumed) if successful
pub fn try_unframe(buffer: &[u8]) -> Option<(u8, &[u8], usize)> {
    if buffer.len() < 3 {
        return None;
    }
    let proto = buffer[0];
    let len = u16::from_be_bytes([buffer[1], buffer[2]]) as usize;
    if buffer.len() < 3 + len {
        return None;
    }
    Some((proto, &buffer[3..3 + len], 3 + len))
}