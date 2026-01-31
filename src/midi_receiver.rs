// MIDI Receiver - receives MIDI events over Iroh and plays audio

use anyhow::Result;
use iroh::Endpoint;
use midi_iroh::{
    midi_note_to_frequency, try_unframe, ADSREnvelope, InstrumentPatch, OscTicket, SynthAdapter,
    Synthesizer, WaveformType, ALPN, PROTO_MIDI,
};
use rodio::{OutputStream, Sink};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

const SAMPLE_RATE: u32 = 44100;
const BASE_AMP: f32 = 2.5;
const VELOCITY_FLOOR: f32 = 0.45;
const FREQ_GAIN_MAX: f32 = 2.0;
const RETRIGGER_OVERLAP_MS: u64 = 50;
const MAX_VOICES: usize = 10;
const LOG_NOTES: bool = true;
const DEBUG_MIDI: bool = false;
const DUPLICATE_FILTER_MS: u64 = 120;

const PIANO_PATCH: InstrumentPatch = InstrumentPatch::Custom {
    name: "Piano (Synth)",
    waveform: WaveformType::Triangle,
    adsr: ADSREnvelope {
        attack: 0.008,
        decay: 0.25,
        sustain: 0.2,
        release: 0.15,
    },
};

struct ActiveNote {
    sink: Sink,
    synth: Arc<Mutex<Synthesizer>>,
    base_amp: f32,
    started_at: Instant,
    released: bool,
}

struct RecentNoteTracker {
    last_triggered: HashMap<(u8, i32), Instant>,
}

impl RecentNoteTracker {
    fn new() -> Self {
        Self {
            last_triggered: HashMap::new(),
        }
    }

    fn should_allow_note(&mut self, channel: u8, note: i32) -> bool {
        let key = (channel, note);
        let now = Instant::now();
        
        if let Some(last) = self.last_triggered.get(&key) {
            if now.duration_since(*last) < std::time::Duration::from_millis(DUPLICATE_FILTER_MS) {
                return false;
            }
        }
        
        self.last_triggered.insert(key, now);
        true
    }
    
    fn cleanup_old_entries(&mut self) {
        let now = Instant::now();
        let threshold = std::time::Duration::from_secs(5);
        self.last_triggered.retain(|_, last| now.duration_since(*last) < threshold);
    }
}

fn note_name(note: i32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[(note.rem_euclid(12)) as usize], (note / 12) - 1)
}

fn data_len_for_status(status: u8) -> Option<usize> {
    match status {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => Some(2),
        0xC0 | 0xD0 => Some(1),
        _ => None,
    }
}

fn system_data_len(status: u8) -> Option<usize> {
    match status {
        0xF1 => Some(1),
        0xF2 => Some(2),
        0xF3 => Some(1),
        0xF6 | 0xF7 => Some(0),
        _ => None,
    }
}

fn steal_oldest_voice(active_notes: &mut HashMap<(u8, i32), ActiveNote>) {
    if active_notes.len() >= MAX_VOICES {
        if let Some((&old_note, _)) = active_notes.iter().min_by_key(|(_, v)| v.started_at) {
            if let Some(old_handle) = active_notes.remove(&old_note) {
                if let Ok(mut s) = old_handle.synth.lock() {
                    s.release();
                }
                old_handle.sink.detach();
            }
        }
    }
}

fn apply_polyphony_gain(active_notes: &HashMap<(u8, i32), ActiveNote>, last_scale: &mut f32) {
    let count = active_notes.len();
    let target = if count == 0 { 0.0 } else { (1.0 / (count as f32).sqrt()).min(1.0) };
    *last_scale = *last_scale * 0.75 + target * 0.25;

    for note in active_notes.values() {
        note.sink.set_volume(note.base_amp * *last_scale);
    }
}

fn release_note(active_notes: &mut HashMap<(u8, i32), ActiveNote>, key: (u8, i32)) {
    if let Some(note_handle) = active_notes.remove(&key) {
        if let Ok(mut s) = note_handle.synth.lock() {
            s.release();
        }
        note_handle.sink.detach();
    }
}

fn log_note(is_on: bool, note: i32) {
    if LOG_NOTES {
        println!("{} | Note {:3} ({})", 
            if is_on { "Note On " } else { "Note Off" }, 
            note, 
            note_name(note)
        );
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    println!("MIDI Receiver");
    println!("Waiting for MIDI connections...\n");

    let (_stream, stream_handle) = OutputStream::try_default()?;
    println!("Audio output ready");

    let endpoint = Endpoint::builder()
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await?;

    let node_addr = endpoint.addr();
    let ticket = OscTicket::new(node_addr);

    println!("\n=== Share this ticket with the MIDI sender ===");
    println!("{}", ticket.to_string()?);
    println!("==============================================\n");

    println!("Listening...");
    while let Some(incoming) = endpoint.accept().await {
        let accepting = match incoming.accept() {
            Ok(accepting) => accepting,
            Err(err) => {
                eprintln!("Connection failed: {}", err);
                continue;
            }
        };
        let stream_handle_clone = stream_handle.clone();

        tokio::spawn(async move {
            match handle_midi_connection(accepting, stream_handle_clone).await {
                Ok(_) => println!("MIDI connection closed"),
                Err(e) => eprintln!("MIDI connection error: {}", e),
            }
        });
    }

    Ok(())
}

async fn handle_midi_connection(
    accepting: iroh::endpoint::Accepting,
    stream_handle: rodio::OutputStreamHandle,
) -> Result<()> {
    let connection = accepting.await?;
    println!("MIDI sender connected: {}", connection.remote_id());

    let mut active_notes: HashMap<(u8, i32), ActiveNote> = HashMap::new();
    let mut sustain_active = [false; 16];
    let mut note_tracker = RecentNoteTracker::new();
    let mut cleanup_counter: u32 = 0;
    let mut last_polyphony_scale: f32 = 1.0;

    let (_send, mut recv) = connection.accept_bi().await?;
    let mut read_buf = vec![0u8; 4096];
    let mut buffer: Vec<u8> = Vec::new();
    let mut last_status: Option<u8> = None;

    let mut stats = MidiStats::default();

    loop {
        match recv.read(&mut read_buf).await? {
            Some(n) => {
                buffer.extend_from_slice(&read_buf[..n]);

                loop {
                    let (proto, payload, consumed) = match try_unframe(&buffer) {
                        Some(v) => v,
                        None => break,
                    };

                    if proto != PROTO_MIDI {
                        if DEBUG_MIDI {
                            println!("Ignoring non-MIDI protocol: {}", proto);
                        }
                        buffer.drain(..consumed);
                        continue;
                    }

                    process_midi_payload(
                        payload,
                        &mut last_status,
                        &mut active_notes,
                        &mut sustain_active,
                        &mut note_tracker,
                        &mut cleanup_counter,
                        &mut last_polyphony_scale,
                        &stream_handle,
                        &mut stats,
                    );

                    buffer.drain(..consumed);
                }
            }
            None => {
                println!("MIDI stream ended");
                break;
            }
        }
    }

    for (_note, note_handle) in active_notes.drain() {
        if let Ok(mut s) = note_handle.synth.lock() {
            s.release();
        }
        note_handle.sink.detach();
    }

    if DEBUG_MIDI {
        stats.print();
    }

    Ok(())
}

#[derive(Default)]
struct MidiStats {
    note_on: u64,
    note_off: u64,
    other: u64,
    unknown: u64,
    invalid: u64,
}

impl MidiStats {
    fn print(&self) {
        println!("MIDI stats: note_on={} note_off={} other={} unknown={} invalid={}",
            self.note_on, self.note_off, self.other, self.unknown, self.invalid
        );
    }
}

fn process_midi_payload(
    payload: &[u8],
    last_status: &mut Option<u8>,
    active_notes: &mut HashMap<(u8, i32), ActiveNote>,
    sustain_active: &mut [bool; 16],
    note_tracker: &mut RecentNoteTracker,
    cleanup_counter: &mut u32,
    last_polyphony_scale: &mut f32,
    stream_handle: &rodio::OutputStreamHandle,
    stats: &mut MidiStats,
) {
    let mut offset = 0;
    
    while offset < payload.len() {
        if payload[offset] >= 0xF8 {
            offset += 1;
            continue;
        }

        let (status_byte, data_start) = if payload[offset] >= 0x80 {
            *last_status = Some(payload[offset]);
            (payload[offset], offset + 1)
        } else {
            match *last_status {
                Some(s) => (s, offset),
                None => {
                    stats.unknown += 1;
                    offset += 1;
                    continue;
                }
            }
        };

        if status_byte >= 0xF0 {
            *last_status = None;
            if let Some(len) = system_data_len(status_byte) {
                offset = data_start + len;
            } else {
                offset = data_start;
            }
            continue;
        }

        let status = status_byte & 0xF0;
        let data_len = match data_len_for_status(status) {
            Some(len) => len,
            None => {
                stats.unknown += 1;
                offset = data_start;
                continue;
            }
        };

        if data_start + data_len > payload.len() {
            break;
        }

        if payload[data_start..data_start + data_len].iter().any(|&b| b >= 0x80) {
            stats.invalid += 1;
            offset = data_start + data_len;
            continue;
        }

        let channel = status_byte & 0x0F;
        
        match status {
            0x90 => {
                let note = payload[data_start] as i32;
                let velocity = payload[data_start + 1];
                let key = (channel, note);
                
                if velocity > 0 {
                    handle_note_on(note, velocity, key, active_notes, note_tracker, 
                                  cleanup_counter, last_polyphony_scale, stream_handle);
                    stats.note_on += 1;
                } else {
                    handle_note_off(note, key, channel as usize, active_notes, 
                                   sustain_active, last_polyphony_scale);
                    stats.note_off += 1;
                }
            }
            0x80 => {
                let note = payload[data_start] as i32;
                let key = (channel, note);
                handle_note_off(note, key, channel as usize, active_notes, 
                               sustain_active, last_polyphony_scale);
                stats.note_off += 1;
            }
            0xB0 => {
                handle_control_change(
                    payload[data_start],
                    payload[data_start + 1],
                    channel as usize,
                    sustain_active,
                    active_notes,
                    last_polyphony_scale,
                );
            }
            _ => {
                stats.other += 1;
            }
        }

        offset = data_start + data_len;
    }
}

fn handle_note_on(
    note: i32,
    velocity: u8,
    key: (u8, i32),
    active_notes: &mut HashMap<(u8, i32), ActiveNote>,
    note_tracker: &mut RecentNoteTracker,
    cleanup_counter: &mut u32,
    last_polyphony_scale: &mut f32,
    stream_handle: &rodio::OutputStreamHandle,
) {
    if !note_tracker.should_allow_note(key.0, note) {
        return;
    }
    
    *cleanup_counter += 1;
    if *cleanup_counter % 100 == 0 {
        note_tracker.cleanup_old_entries();
    }
    
    let now = Instant::now();
    if let Some(old_note) = active_notes.remove(&key) {
        let elapsed = now.duration_since(old_note.started_at);
        if elapsed < std::time::Duration::from_millis(RETRIGGER_OVERLAP_MS) {
            old_note.sink.stop();
        } else {
            if let Ok(mut s) = old_note.synth.lock() {
                s.release();
            }
            old_note.sink.detach();
        }
    }

    log_note(true, note);

    let frequency = midi_note_to_frequency(note);
    steal_oldest_voice(active_notes);

    if let Ok(sink) = Sink::try_new(stream_handle) {
        let vel_gain = (velocity as f32 / 127.0).max(VELOCITY_FLOOR);
        let freq_gain = (440.0 / frequency).sqrt().clamp(1.0, FREQ_GAIN_MAX);
        let base_amp = BASE_AMP * vel_gain * freq_gain;
        sink.set_volume(base_amp);

        let synth = Arc::new(Mutex::new(Synthesizer::new(frequency, PIANO_PATCH, SAMPLE_RATE)));
        let adapter = SynthAdapter::new(synth.clone(), SAMPLE_RATE);
        sink.append(adapter);
        sink.play();

        active_notes.insert(key, ActiveNote {
            sink,
            synth,
            base_amp,
            started_at: now,
            released: false,
        });
        
        apply_polyphony_gain(active_notes, last_polyphony_scale);
    }
}

fn handle_note_off(
    note: i32,
    key: (u8, i32),
    channel_idx: usize,
    active_notes: &mut HashMap<(u8, i32), ActiveNote>,
    sustain_active: &[bool; 16],
    last_polyphony_scale: &mut f32,
) {
    log_note(false, note);

    if channel_idx < sustain_active.len() && sustain_active[channel_idx] {
        if let Some(note_handle) = active_notes.get_mut(&key) {
            note_handle.released = true;
        }
    } else {
        release_note(active_notes, key);
    }
    
    apply_polyphony_gain(active_notes, last_polyphony_scale);
}

fn handle_control_change(
    controller: u8,
    value: u8,
    channel_idx: usize,
    sustain_active: &mut [bool; 16],
    active_notes: &mut HashMap<(u8, i32), ActiveNote>,
    last_polyphony_scale: &mut f32,
) {
    if controller == 64 && channel_idx < sustain_active.len() {
        let down = value >= 64;
        let was_down = sustain_active[channel_idx];
        sustain_active[channel_idx] = down;

        if was_down && !down {
            let to_release: Vec<(u8, i32)> = active_notes
                .iter()
                .filter(|((ch, _), note)| *ch == channel_idx as u8 && note.released)
                .map(|(k, _)| *k)
                .collect();
            
            for key in to_release {
                release_note(active_notes, key);
            }
            
            apply_polyphony_gain(active_notes, last_polyphony_scale);
        }
    }
}
