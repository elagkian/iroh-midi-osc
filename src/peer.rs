use anyhow::Result;
use device_query::{DeviceQuery, DeviceState, Keycode};
use iroh::Endpoint;
use midi_iroh::{InstrumentPatch, OscTicket, ALPN};

#[cfg(not(feature = "soundfont"))]
use midi_iroh::{midi_note_to_frequency, SynthAdapter, Synthesizer};

use rodio::{OutputStream, Sink};
use rosc::{decoder, encoder, OscMessage, OscPacket, OscType};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(feature = "soundfont")]
use oxisynth::{MidiEvent, SoundFont, Synth, SynthDescriptor};
#[cfg(feature = "soundfont")]
use rodio::Source;
#[cfg(feature = "soundfont")]
use std::fs::File;

fn instrument_name(idx: i32) -> &'static str {
    #[cfg(not(feature = "soundfont"))]
    {
        match idx {
            0 => "Piano",
            1 => "Organ",
            2 => "Strings",
            3 => "Bass",
            _ => "Unknown",
        }
    }
    #[cfg(feature = "soundfont")]
    {
        match idx {
            0 => "Violin (SF2)",
            1 => "Trumpet (SF2)",
            2 => "Flute (SF2)",
            3 => "Marimba (SF2)",
            4 => "Grand Piano (SF2)",
            5 => "Electric Piano (SF2)",
            6 => "Acoustic Guitar (SF2)",
            7 => "Acoustic Bass (SF2)",
            _ => "Unknown",
        }
    }
}

fn key_to_note(key: &Keycode) -> Option<i32> {
    match key {
        Keycode::A => Some(60),
        Keycode::S => Some(62),
        Keycode::D => Some(64),
        Keycode::F => Some(65),
        Keycode::G => Some(67),
        Keycode::H => Some(69),
        Keycode::J => Some(71),
        Keycode::K => Some(72),
        Keycode::Q => Some(72),
        Keycode::W => Some(74),
        Keycode::E => Some(76),
        Keycode::R => Some(77),
        Keycode::T => Some(79),
        Keycode::Z => Some(81),
        Keycode::U => Some(83),
        Keycode::I => Some(84),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.len() < 2 {
        print_usage();
        return Ok(());
    }

    let mode = &args[1];

    match mode.as_str() {
        "host" => run_host().await,
        "connect" => {
            if args.len() < 3 {
                println!("Error: Missing ticket for connect mode");
                print_usage();
                return Ok(());
            }
            run_connect(&args[2]).await
        }
        _ => {
            println!("Error: Unknown mode '{}'", mode);
            print_usage();
            Ok(())
        }
    }
}

async fn run_host() -> Result<()> {
    println!("Starting bidirectional peer (HOST mode)...");

    let (_stream, stream_handle) = OutputStream::try_default()?;
    println!("Audio output ready");

    // Setup SoundFont if enabled
    #[cfg(feature = "soundfont")]
    let synth = {
        let synth = Arc::new(std::sync::Mutex::new(Synth::new(SynthDescriptor::default())?));
        match File::open("assets/FluidR3_GM/FluidR3_GM.sf2") {
            Ok(mut file) => match SoundFont::load(&mut file) {
                Ok(sf) => {
                    synth.lock().unwrap().add_font(sf, true);
                    println!("SoundFont loaded: FluidR3_GM.sf2");
                    Some(synth)
                }
                Err(e) => {
                    eprintln!(" Failed to load SoundFont: {}", e);
                    None
                }
            },
            Err(e) => {
                eprintln!("Failed to load SoundFont: {}", e);
                None
            }
        }
    };

    let endpoint = Endpoint::builder().alpns(vec![ALPN.to_vec()]).bind().await?;
    let node_addr = endpoint.addr();
    let ticket = OscTicket::new(node_addr);

    println!("\n=== Share this ticket with other peer ===");
    println!("{}", ticket.to_string()?);
    println!("=========================================\n");

    println!("Waiting for peer connection...");

    let stream_handle_arc = Arc::new(stream_handle);

    while let Some(incoming) = endpoint.accept().await {
        let accepting = match incoming.accept() {
            Ok(accepting) => accepting,
            Err(err) => {
                eprintln!("Incoming connection failed: {}", err);
                continue;
            }
        };

        let stream_handle_clone = stream_handle_arc.clone();

        #[cfg(feature = "soundfont")]
        let synth_clone = synth.clone();

        tokio::spawn(async move {
            #[cfg(feature = "soundfont")]
            let result = handle_bidirectional_peer(accepting, stream_handle_clone, synth_clone).await;
            #[cfg(not(feature = "soundfont"))]
            let result = handle_bidirectional_peer(accepting, stream_handle_clone).await;

            match result {
                Ok(_) => println!("Peer connection closed"),
                Err(e) => eprintln!("Peer connection error: {}", e),
            }
        });
    }

    Ok(())
}

async fn run_connect(ticket_str: &str) -> Result<()> {
    println!("Starting bidirectional peer (CONNECT mode)...");

    let (_stream, stream_handle) = OutputStream::try_default()?;
    println!("Audio output ready");

    // Setup SoundFont if enabled
    #[cfg(feature = "soundfont")]
    let synth = {
        let synth = Arc::new(std::sync::Mutex::new(Synth::new(SynthDescriptor::default())?));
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

    println!("Connecting to peer...");

    let endpoint = Endpoint::builder().bind().await?;
    let ticket = OscTicket::from_string(ticket_str)?;
    let connection = endpoint.connect(ticket.node_addr, ALPN).await?;

    println!("Connected to peer!");

    let stream_handle_arc = Arc::new(stream_handle);

    #[cfg(feature = "soundfont")]
    let result = handle_bidirectional_peer_with_connection(connection, stream_handle_arc, synth).await;
    #[cfg(not(feature = "soundfont"))]
    let result = handle_bidirectional_peer_with_connection(connection, stream_handle_arc).await;

    result
}

#[cfg(feature = "soundfont")]
async fn handle_bidirectional_peer(
    accepting: iroh::endpoint::Accepting,
    stream_handle: Arc<rodio::OutputStreamHandle>,
    soundfont_synth: Option<Arc<std::sync::Mutex<Synth>>>,
) -> Result<()> {
    let connection = accepting.await?;
    println!("Peer connected: {}", connection.remote_id());
    print_controls();

    let (send, recv) = connection.accept_bi().await?;
    let send = Arc::new(tokio::sync::Mutex::new(send));
    let recv = Arc::new(tokio::sync::Mutex::new(recv));

    let recv_clone = recv.clone();
    let stream_handle_clone = stream_handle.clone();
    let synth_clone = soundfont_synth.clone();
    tokio::spawn(async move {
        if let Err(e) = receive_task(recv_clone, stream_handle_clone, synth_clone).await {
            eprintln!("Receive task error: {}", e);
        }
    });

    keyboard_task(send).await
}

#[cfg(not(feature = "soundfont"))]
async fn handle_bidirectional_peer(
    accepting: iroh::endpoint::Accepting,
    stream_handle: Arc<rodio::OutputStreamHandle>,
) -> Result<()> {
    let connection = accepting.await?;
    println!("Peer connected: {}", connection.remote_id());
    print_controls();

    let (send, recv) = connection.accept_bi().await?;
    let send = Arc::new(tokio::sync::Mutex::new(send));
    let recv = Arc::new(tokio::sync::Mutex::new(recv));

    let recv_clone = recv.clone();
    let stream_handle_clone = stream_handle.clone();
    tokio::spawn(async move {
        if let Err(e) = receive_task(recv_clone, stream_handle_clone).await {
            eprintln!("Receive task error: {}", e);
        }
    });

    keyboard_task(send).await
}

#[cfg(feature = "soundfont")]
async fn handle_bidirectional_peer_with_connection(
    connection: iroh::endpoint::Connection,
    stream_handle: Arc<rodio::OutputStreamHandle>,
    soundfont_synth: Option<Arc<std::sync::Mutex<Synth>>>,
) -> Result<()> {
    println!("Connected to peer!");
    print_controls();

    let (send, recv) = connection.open_bi().await?;
    let send = Arc::new(tokio::sync::Mutex::new(send));
    let recv = Arc::new(tokio::sync::Mutex::new(recv));

    let recv_clone = recv.clone();
    let stream_handle_clone = stream_handle.clone();
    let synth_clone = soundfont_synth.clone();
    tokio::spawn(async move {
        if let Err(e) = receive_task(recv_clone, stream_handle_clone, synth_clone).await {
            eprintln!("Receive task error: {}", e);
        }
    });

    keyboard_task(send).await
}

#[cfg(not(feature = "soundfont"))]
async fn handle_bidirectional_peer_with_connection(
    connection: iroh::endpoint::Connection,
    stream_handle: Arc<rodio::OutputStreamHandle>,
) -> Result<()> {
    println!("Connected to peer!");
    print_controls();

    let (send, recv) = connection.open_bi().await?;
    let send = Arc::new(tokio::sync::Mutex::new(send));
    let recv = Arc::new(tokio::sync::Mutex::new(recv));

    let recv_clone = recv.clone();
    let stream_handle_clone = stream_handle.clone();
    tokio::spawn(async move {
        if let Err(e) = receive_task(recv_clone, stream_handle_clone).await {
            eprintln!("Receive task error: {}", e);
        }
    });

    keyboard_task(send).await
}

async fn keyboard_task(send: Arc<tokio::sync::Mutex<iroh::endpoint::SendStream>>) -> Result<()> {
    let device_state = DeviceState::new();
    let mut pressed_keys: HashSet<Keycode> = HashSet::new();
    let mut instrument_keys: HashSet<Keycode> = HashSet::new();
    let mut octave_keys: HashSet<Keycode> = HashSet::new();
    let mut volume_keys: HashSet<Keycode> = HashSet::new();

    let mut current_instrument = InstrumentPatch::PIANO;
    let mut octave_offset: i32 = 0;
    let mut velocity: i32 = 100;

    loop {
        let keys: Vec<Keycode> = device_state.get_keys();

        if keys.contains(&Keycode::Escape) {
            println!("\nExiting...");
            break;
        }

        for key in &keys {
            if !instrument_keys.contains(key) {
                let new_instrument_idx = match key {
                    Keycode::Key1 => Some(0),
                    Keycode::Key2 => Some(1),
                    Keycode::Key3 => Some(2),
                    Keycode::Key4 => Some(3),
                    #[cfg(feature = "soundfont")]
                    Keycode::Key5 => Some(4),
                    #[cfg(feature = "soundfont")]
                    Keycode::Key6 => Some(5),
                    #[cfg(feature = "soundfont")]
                    Keycode::Key7 => Some(6),
                    #[cfg(feature = "soundfont")]
                    Keycode::Key8 => Some(7),
                    _ => None,
                };

                if let Some(idx) = new_instrument_idx {
                    current_instrument = InstrumentPatch::from_index(idx);
                    println!("Switched to: {}", instrument_name(idx as i32));
                    instrument_keys.insert(*key);
                }
            }
        }

        let current_keys_set: HashSet<Keycode> = keys.iter().copied().collect();
        instrument_keys.retain(|k| current_keys_set.contains(k));

        for key in &keys {
            if !octave_keys.contains(key) {
                match key {
                    Keycode::O if octave_offset < 2 => {
                        octave_offset += 1;
                        println!(
                            "Octave: {}",
                            if octave_offset > 0 {
                                format!("+{}", octave_offset)
                            } else {
                                octave_offset.to_string()
                            }
                        );
                        octave_keys.insert(*key);
                    }
                    Keycode::L if octave_offset > -2 => {
                        octave_offset -= 1;
                        println!(
                            "Octave: {}",
                            if octave_offset > 0 {
                                format!("+{}", octave_offset)
                            } else {
                                octave_offset.to_string()
                            }
                        );
                        octave_keys.insert(*key);
                    }
                    _ => {}
                }
            }
        }
        octave_keys.retain(|k| current_keys_set.contains(k));

        for key in &keys {
            if !volume_keys.contains(key) {
                match key {
                    Keycode::M if velocity < 127 => {
                        velocity = (velocity + 10).min(127);
                        println!("Volume: {}/127", velocity);
                        volume_keys.insert(*key);
                    }
                    Keycode::N if velocity > 0 => {
                        velocity = (velocity - 10).max(0);
                        println!("Volume: {}/127", velocity);
                        volume_keys.insert(*key);
                    }
                    _ => {}
                }
            }
        }
        volume_keys.retain(|k| current_keys_set.contains(k));

        for key in &keys {
            if !pressed_keys.contains(key) {
                if let Some(base_note) = key_to_note(key) {
                    let note = (base_note + (octave_offset * 12)).clamp(0, 127);
                    println!(
                        "Key {:?} pressed - Note {} ({})",
                        key,
                        note,
                        instrument_name(current_instrument.to_index())
                    );

                    let msg = OscMessage {
                        addr: "/midi/noteon".to_string(),
                        args: vec![
                            OscType::Int(0),
                            OscType::Int(note),
                            OscType::Int(velocity),
                            OscType::Int(current_instrument.to_index()),
                        ],
                    };

                    let packet = OscPacket::Message(msg);
                    let encoded = encoder::encode(&packet)?;
                    send.lock().await.write_all(&encoded).await?;
                }
                pressed_keys.insert(*key);
            }
        }

        // Note off
        let released: Vec<Keycode> = pressed_keys.difference(&current_keys_set).copied().collect();
        for key in released {
            if let Some(base_note) = key_to_note(&key) {
                let note = (base_note + (octave_offset * 12)).clamp(0, 127);
                println!("Key {:?} released - Note {}", key, note);

                let msg = OscMessage {
                    addr: "/midi/noteoff".to_string(),
                    args: vec![OscType::Int(0), OscType::Int(note)],
                };

                let packet = OscPacket::Message(msg);
                let encoded = encoder::encode(&packet)?;
                send.lock().await.write_all(&encoded).await?;
            }
            pressed_keys.remove(&key);
        }

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
    }

    send.lock().await.finish()?;
    Ok(())
}

#[cfg(feature = "soundfont")]
async fn receive_task(
    recv: Arc<tokio::sync::Mutex<iroh::endpoint::RecvStream>>,
    stream_handle: Arc<rodio::OutputStreamHandle>,
    soundfont_synth: Option<Arc<std::sync::Mutex<Synth>>>,
) -> Result<()> {
    let soundfont_sink = if soundfont_synth.is_some() {
        Some(Sink::try_new(&*stream_handle)?)
    } else {
        None
    };

    let mut sf_active_notes: HashMap<i32, u8> = HashMap::new();

    let mut buf = vec![0u8; 4096];

    loop {
        let n = {
            let mut recv_guard = recv.lock().await;
            match recv_guard.read(&mut buf).await? {
                Some(n) => n,
                None => {
                    println!("Peer disconnected");
                    break;
                }
            }
        };

        match decoder::decode_udp(&buf[..n]) {
            Ok((_, OscPacket::Message(msg))) => match msg.addr.as_str() {
                "/midi/noteon" => {
                    if let [OscType::Int(_ch), OscType::Int(note), OscType::Int(vel), OscType::Int(instrument_idx)] =
                        &msg.args[..]
                    {
                        let idx = *instrument_idx as usize;
                        let patch_name = instrument_name(*instrument_idx);

                        println!(
                            "Incoming Note On: note={}, velocity={}, instrument={}",
                            note, vel, patch_name
                        );

                        if idx <= 7 {
                            if let Some(ref synth_arc) = soundfont_synth {
                                let mut synth = synth_arc.lock().unwrap();

                                let preset = match idx {
                                    0 => 40,  // Violin
                                    1 => 56,  // Trumpet
                                    2 => 73,  // Flute
                                    3 => 12,  // Marimba
                                    4 => 0,   // Grand Piano
                                    5 => 4,   // Electric Piano
                                    6 => 24,  // Guitar
                                    7 => 32,  // Bass
                                    _ => 0,
                                };

                                synth
                                    .send_event(MidiEvent::ProgramChange {
                                        channel: 0,
                                        program_id: preset,
                                    })
                                    .ok();

                                synth
                                    .send_event(MidiEvent::NoteOn {
                                        channel: 0,
                                        key: *note as u8,
                                        vel: *vel as u8,
                                    })
                                    .ok();

                                sf_active_notes.insert(*note, *vel as u8);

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
                        println!("Incoming Note Off: note={}", note);

                        if sf_active_notes.contains_key(note) {
                            if let Some(ref synth_arc) = soundfont_synth {
                                synth_arc
                                    .lock()
                                    .unwrap()
                                    .send_event(MidiEvent::NoteOff {
                                        channel: 0,
                                        key: *note as u8,
                                    })
                                    .ok();
                                sf_active_notes.remove(note);
                            }
                        }
                    }
                }
                _ => {}
            },
            Err(e) => eprintln!("Failed to decode OSC: {}", e),
            _ => {}
        }
    }

    Ok(())
}

#[cfg(not(feature = "soundfont"))]
async fn receive_task(
    recv: Arc<tokio::sync::Mutex<iroh::endpoint::RecvStream>>,
    stream_handle: Arc<rodio::OutputStreamHandle>,
) -> Result<()> {
    let mut active_notes: HashMap<i32, (Sink, Arc<std::sync::Mutex<Synthesizer>>)> = HashMap::new();
    let mut buf = vec![0u8; 4096];

    loop {
        let n = {
            let mut recv_guard = recv.lock().await;
            match recv_guard.read(&mut buf).await? {
                Some(n) => n,
                None => {
                    println!("Peer disconnected");
                    break;
                }
            }
        };

        match decoder::decode_udp(&buf[..n]) {
            Ok((_, OscPacket::Message(msg))) => match msg.addr.as_str() {
                "/midi/noteon" => {
                    if let [OscType::Int(_ch), OscType::Int(note), OscType::Int(vel), OscType::Int(instrument_idx)] =
                        &msg.args[..]
                    {
                        let patch = InstrumentPatch::from_index(*instrument_idx as usize);
                        let idx = *instrument_idx as usize;
                        let patch_name = instrument_name(*instrument_idx);

                        println!(
                            "Incoming Note On: note={}, velocity={}, instrument={}",
                            note, vel, patch_name
                        );

                        if idx <= 3 {
                            let frequency = midi_note_to_frequency(*note);
                            let synth = Synthesizer::new(frequency, patch, 48000);
                            let synth_arc = Arc::new(std::sync::Mutex::new(synth));

                            if let Ok(sink) = Sink::try_new(&*stream_handle) {
                                let adapter = SynthAdapter::new(synth_arc.clone(), 48000);
                                sink.append(adapter);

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
                        println!("Incoming Note Off: note={}", note);

                        if let Some((_, synth_arc)) = active_notes.get(note) {
                            synth_arc.lock().unwrap().release();
                        }
                    }
                }
                _ => {}
            },
            Err(e) => eprintln!("Failed to decode OSC: {}", e),
            _ => {}
        }
    }

    for (_note, (sink, _)) in active_notes.drain() {
        sink.stop();
    }

    Ok(())
}

#[cfg(feature = "soundfont")]
struct SoundFontSource {
    synth: Arc<std::sync::Mutex<Synth>>,
    sample_rate: u32,
    buffer: Vec<f32>,
    buffer_pos: usize,
}

#[cfg(feature = "soundfont")]
impl SoundFontSource {
    fn new(synth: Arc<std::sync::Mutex<Synth>>) -> Self {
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

fn print_usage() {
    println!("\nBidirectional MIDI Peer");
    println!("\nUsage:");
    println!("  osc-peer host          - Start as host and wait for connection");
    println!("  osc-peer connect <ticket> - Connect to a host peer");
}

fn print_controls() {
    println!("\nKeyboard Layout:");
    println!("  Q W E R T Y U I  - Upper octave (C5-C6)");
    println!("  A S D F G H J K  - Lower octave (C4-C5)");
    println!("\nOctave Control:");
    println!("  O - Octave up (+1, max +2)");
    println!("  L - Octave down (-1, min -2)");
    println!("\nVolume Control:");
    println!("  M - Volume up (+10, max 127)");
    println!("  N - Volume down (-10, min 0)");
    println!("\nInstrument Selection:");

    #[cfg(not(feature = "soundfont"))]
    {
        println!("  1 - Piano (bright, percussive)");
        println!("  2 - Organ (sustained, pure)");
        println!("  3 - Strings (smooth, slow attack)");
        println!("  4 - Bass (deep, punchy)");
        println!("  5-8 - (SoundFont disabled, build with --features soundfont)");
    }

    #[cfg(feature = "soundfont")]
    {
        println!("  1 - Violin (SoundFont)");
        println!("  2 - Trumpet (SoundFont)");
        println!("  3 - Flute (SoundFont)");
        println!("  4 - Marimba (SoundFont)");
        println!("  5 - Grand Piano (SoundFont)");
        println!("  6 - Electric Piano (SoundFont)");
        println!("  7 - Acoustic Guitar (SoundFont)");
        println!("  8 - Acoustic Bass (SoundFont)");
    }

    println!("\nPress ESC to quit");
    println!();
}
