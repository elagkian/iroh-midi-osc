use anyhow::Result;
use iroh::Endpoint;
use midi_iroh::{OscTicket, ALPN};

#[cfg(not(feature = "soundfont"))]
use midi_iroh::{midi_note_to_frequency, InstrumentPatch, SynthAdapter, Synthesizer};

use rodio::{OutputStream, Sink};

#[cfg(feature = "soundfont")]
use rodio::Source;
use rosc::{decoder, OscPacket, OscType};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[cfg(feature = "soundfont")]
use oxisynth::{MidiEvent, SoundFont, Synth, SynthDescriptor};
#[cfg(feature = "soundfont")]
use std::fs::File;

#[tokio::main]
async fn main() -> Result<()> {
    println!("Starting receiver...");

    let (_stream, stream_handle) = OutputStream::try_default()?;

    println!("Audio output ready");

    #[cfg(feature = "soundfont")]
    let synth = {
        let synth = Arc::new(Mutex::new(Synth::new(SynthDescriptor::default())?));
        match File::open("assets/FluidR3_GM/FluidR3_GM.sf2") {
            Ok(mut file) => match SoundFont::load(&mut file) {
                Ok(sf) => {
                    synth.lock().unwrap().add_font(sf, true);
                    println!("SoundFont loaded: FluidR3_GM.sf2");
                    Some(synth)
                }
                Err(e) => {
                    eprintln!("Failed to load SoundFont: {}", e);
                    None
                }
            },
            Err(e) => {
                eprintln!("Failed to open SoundFont file: {}", e);
                None
            }
        }
    };

    let endpoint = Endpoint::builder().alpns(vec![ALPN.to_vec()]).bind().await?;

    let node_addr = endpoint.addr();
    let ticket = OscTicket::new(node_addr);

    println!("\n=== Share this ticket with sender ===");
    println!("{}", ticket.to_string()?);
    println!("=====================================\n");

    println!("Waiting for connections...");
    while let Some(incoming) = endpoint.accept().await {
        let accepting = match incoming.accept() {
            Ok(accepting) => accepting,
            Err(err) => {
                eprintln!("Incoming connection failed: {}", err);
                continue;
            }
        };
        let stream_handle_clone = stream_handle.clone();

        #[cfg(feature = "soundfont")]
        let synth_clone = synth.clone();

        tokio::spawn(async move {
            #[cfg(feature = "soundfont")]
            let result = handle_connection(accepting, stream_handle_clone, synth_clone).await;
            #[cfg(not(feature = "soundfont"))]
            let result = handle_connection(accepting, stream_handle_clone).await;

            match result {
                Ok(_) => println!("Connection closed"),
                Err(e) => eprintln!("Connection error: {}", e),
            }
        });
    }

    Ok(())
}

#[cfg(feature = "soundfont")]
async fn handle_connection(
    accepting: iroh::endpoint::Accepting,
    stream_handle: rodio::OutputStreamHandle,
    soundfont_synth: Option<Arc<Mutex<Synth>>>,
) -> Result<()> {
    let connection = accepting.await?;
    println!("Connected to: {}", connection.remote_id());

    let soundfont_sink = if soundfont_synth.is_some() {
        Some(Sink::try_new(&stream_handle)?)
    } else {
        None
    };

    let mut sf_active_notes: HashMap<i32, u8> = HashMap::new();

    let (_send, mut recv) = connection.accept_bi().await?;
    let mut buf = vec![0u8; 4096];

    loop {
        match recv.read(&mut buf).await? {
            Some(n) => match decoder::decode_udp(&buf[..n]) {
                Ok((_, OscPacket::Message(msg))) => match msg.addr.as_str() {
                    "/midi/noteon" => {
                        if let [OscType::Int(_ch), OscType::Int(note), OscType::Int(vel), OscType::Int(instrument_idx)] =
                            &msg.args[..]
                        {
                            let idx = *instrument_idx as usize;
                            
                            let patch_name = match idx {
                                0 => "Violin (SF2)",
                                1 => "Trumpet (SF2)",
                                2 => "Flute (SF2)",
                                3 => "Marimba (SF2)",
                                4 => "Grand Piano (SF2)",
                                5 => "Electric Piano (SF2)",
                                6 => "Acoustic Guitar (SF2)",
                                7 => "Acoustic Bass (SF2)",
                                _ => "Unknown",
                            };
                            
                            println!(
                                "Note On: note={}, velocity={}, instrument={}",
                                note,
                                vel,
                                patch_name
                            );

                            if idx <= 7 {
                                if let Some(ref synth_arc) = soundfont_synth {
                                    let mut synth = synth_arc.lock().unwrap();
                                    
                                    let preset = match idx {
                                        0 => 40,
                                        1 => 56,
                                        2 => 73,
                                        3 => 12,
                                        4 => 0,
                                        5 => 4,
                                        6 => 24,
                                        7 => 32,
                                        _ => 0,
                                    };
                                    
                                    synth.send_event(MidiEvent::ProgramChange {
                                        channel: 0,
                                        program_id: preset,
                                    }).ok();

                                    synth.send_event(MidiEvent::NoteOn {
                                        channel: 0,
                                        key: *note as u8,
                                        vel: *vel as u8,
                                    }).ok();

                                    sf_active_notes.insert(*note, *vel as u8);

                                    println!("Playing {} (preset {})", patch_name, preset);

                                    if let Some(ref sink) = soundfont_sink {
                                        if sink.empty() {
                                            let source = SoundFontSource::new(synth_arc.clone());
                                            sink.append(source);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "/midi/noteoff" => {
                        if let [OscType::Int(_ch), OscType::Int(note)] = &msg.args[..] {
                            println!("Note Off: note={}", note);

                            if sf_active_notes.contains_key(note) {
                                if let Some(ref synth_arc) = soundfont_synth {
                                    synth_arc.lock().unwrap().send_event(MidiEvent::NoteOff {
                                        channel: 0,
                                        key: *note as u8,
                                    }).ok();
                                    sf_active_notes.remove(note);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                Err(e) => eprintln!("Failed to decode OSC: {}", e),
                _ => {}
            },
            None => {
                println!("Stream ended");
                break;
            }
        }
    }

    Ok(())
}

#[cfg(not(feature = "soundfont"))]
async fn handle_connection(
    accepting: iroh::endpoint::Accepting,
    stream_handle: rodio::OutputStreamHandle,
) -> Result<()> {
    let connection = accepting.await?;
    println!("Connected to: {}", connection.remote_id());

    let mut active_notes: HashMap<i32, (Sink, Arc<Mutex<Synthesizer>>)> = HashMap::new();

    let (_send, mut recv) = connection.accept_bi().await?;
    let mut buf = vec![0u8; 4096];

    loop {
        match recv.read(&mut buf).await? {
            Some(n) => match decoder::decode_udp(&buf[..n]) {
                Ok((_, OscPacket::Message(msg))) => match msg.addr.as_str() {
                    "/midi/noteon" => {
                        if let [OscType::Int(_ch), OscType::Int(note), OscType::Int(vel), OscType::Int(instrument_idx)] =
                            &msg.args[..]
                        {
                            let patch = InstrumentPatch::from_index(*instrument_idx as usize);
                            let idx = *instrument_idx as usize;
                            
                            let patch_name = match idx {
                                0 => "Piano (Synth)",
                                1 => "Organ (Synth)",
                                2 => "Strings (Synth)",
                                3 => "Bass (Synth)",
                                _ => "Unknown",
                            };
                            
                            println!(
                                "Note On: note={}, velocity={}, instrument={}",
                                note,
                                vel,
                                patch_name
                            );

                            if idx <= 3 {
                                let frequency = midi_note_to_frequency(*note);
                                let synth = Synthesizer::new(frequency, patch, 48000);
                                let synth_arc = Arc::new(Mutex::new(synth));

                                if let Ok(sink) = Sink::try_new(&stream_handle) {
                                    let adapter = SynthAdapter::new(synth_arc.clone(), 48000);
                                    sink.append(adapter);
                                    println!("Playing {} at {:.2} Hz", patch_name, frequency);

                                    if let Some((old_sink, _)) =
                                        active_notes.insert(*note, (sink, synth_arc))
                                    {
                                        old_sink.stop();
                                    }
                                }
                            }
                        }
                    }
                    "/midi/noteoff" => {
                        if let [OscType::Int(_ch), OscType::Int(note)] = &msg.args[..] {
                            println!("Note Off: note={}", note);

                            if let Some((_, synth_arc)) = active_notes.get(note) {
                                synth_arc.lock().unwrap().release();
                                println!("Releasing note {}", note);
                            }
                        }
                    }
                    _ => {}
                },
                Err(e) => eprintln!("Failed to decode OSC: {}", e),
                _ => {}
            },
            None => {
                println!("Stream ended");
                break;
            }
        }
    }

    for (_note, (sink, _)) in active_notes.drain() {
        sink.stop();
    }

    Ok(())
}

#[cfg(feature = "soundfont")]
struct SoundFontSource {
    synth: Arc<Mutex<Synth>>,
    sample_rate: u32,
    buffer: Vec<f32>,
    buffer_pos: usize,
}

#[cfg(feature = "soundfont")]
impl SoundFontSource {
    fn new(synth: Arc<Mutex<Synth>>) -> Self {
        Self {
            synth,
            sample_rate: 44100,
            buffer: vec![0.0; 1024],
            buffer_pos: 0,
        }
    }
}

#[cfg(feature = "soundfont")]
impl Iterator for SoundFontSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.buffer_pos >= self.buffer.len() {
            self.synth.lock().unwrap().write(&mut self.buffer[..]);
            self.buffer_pos = 0;
        }
        let sample = self.buffer[self.buffer_pos];
        self.buffer_pos += 1;
        Some(sample)
    }
}

#[cfg(feature = "soundfont")]
impl Source for SoundFontSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}
