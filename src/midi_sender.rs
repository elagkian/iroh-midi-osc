// MIDI Sender - Interactive keyboard + MIDI file playback

use anyhow::Result;
use device_query::{DeviceQuery, DeviceState, Keycode};
use iroh::Endpoint;
use midir::MidiInput;
use midi_iroh::{frame, MidiEvent, OscTicket, ALPN, PROTO_MIDI};
use midly::{Smf, Timing, TrackEventKind};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Live,
    File,
    MidiDevice,
}

struct MidiSender {
    send_stream: iroh::endpoint::SendStream,
}

impl MidiSender {
    async fn connect(ticket: &str) -> Result<Self> {
        let endpoint = Endpoint::builder().bind().await?;
        let ticket_obj = OscTicket::from_string(ticket)?;
        let connection = endpoint.connect(ticket_obj.node_addr, ALPN).await?;
        let (send_stream, _recv) = connection.open_bi().await?;
        Ok(Self { send_stream })
    }

    async fn send_event(&mut self, event: MidiEvent) -> Result<()> {
        let midi_bytes = match event {
            MidiEvent::NoteOn { note, velocity } => [0x90, note, velocity],
            MidiEvent::NoteOff { note } => [0x80, note, 0],
        };
        let framed = frame(PROTO_MIDI, &midi_bytes);
        self.send_stream.write_all(&framed).await?;
        Ok(())
    }

    async fn close(mut self) -> Result<()> {
        self.send_stream.finish()?;
        Ok(())
    }
}

fn key_to_note(key: &Keycode) -> Option<u8> {
    match key {
        Keycode::A => Some(60), Keycode::S => Some(62), Keycode::D => Some(64),
        Keycode::F => Some(65), Keycode::G => Some(67), Keycode::H => Some(69),
        Keycode::J => Some(71), Keycode::K => Some(72),
        Keycode::Q => Some(72), Keycode::W => Some(74), Keycode::E => Some(76),
        Keycode::R => Some(77), Keycode::T => Some(79), Keycode::Z => Some(81),
        Keycode::U => Some(83), Keycode::I => Some(84),
        _ => None,
    }
}

fn check_mode_switch(keys: &[Keycode], key_pressed: &mut bool, target_key: Keycode) -> bool {
    if keys.contains(&target_key) {
        if !*key_pressed {
            *key_pressed = true;
            return true;
        }
    } else {
        *key_pressed = false;
    }
    false
}

async fn stop_all_notes(sender: &mut MidiSender, active_notes: &HashSet<u8>) -> Result<()> {
    for &note in active_notes {
        sender.send_event(MidiEvent::NoteOff { note }).await?;
    }
    Ok(())
}

async fn live_keyboard_mode(sender: &mut MidiSender, device_state: &DeviceState) -> Result<Mode> {
    let mut pressed_keys: HashSet<Keycode> = HashSet::new();
    let mut key2_pressed = false;
    let mut key3_pressed = false;
    
    loop {
        let keys: Vec<Keycode> = device_state.get_keys();
        
        if keys.contains(&Keycode::Escape) {
            println!("\nESC pressed - Closing connection...");
            return Err(anyhow::anyhow!("User quit"));
        }
        
        if check_mode_switch(&keys, &mut key2_pressed, Keycode::Key2) {
            for key in pressed_keys.iter() {
                if let Some(note) = key_to_note(key) {
                    sender.send_event(MidiEvent::NoteOff { note }).await?;
                }
            }
            println!("\nSwitching to File mode...");
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(Mode::File);
        }
        
        if check_mode_switch(&keys, &mut key3_pressed, Keycode::Key3) {
            for key in pressed_keys.iter() {
                if let Some(note) = key_to_note(key) {
                    sender.send_event(MidiEvent::NoteOff { note }).await?;
                }
            }
            println!("\nSwitching to MIDI Device mode...");
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(Mode::MidiDevice);
        }
        
        for key in &keys {
            if !pressed_keys.contains(key) && !key2_pressed {
                if let Some(note) = key_to_note(key) {
                    println!("Note On  | Note {:3}", note);
                    sender.send_event(MidiEvent::NoteOn { note, velocity: 80 }).await?;
                }
                pressed_keys.insert(*key);
            }
        }
        
        let current_keys: HashSet<Keycode> = keys.into_iter().collect();
        let released: Vec<Keycode> = pressed_keys.difference(&current_keys).copied().collect();
        
        for key in released {
            if let Some(note) = key_to_note(&key) {
                println!("Note Off | Note {:3}", note);
                sender.send_event(MidiEvent::NoteOff { note }).await?;
            }
            pressed_keys.remove(&key);
        }
        
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[derive(Clone)]
struct TimedEvent {
    time_micros: u64,
    note: u8,
    velocity: u8,
    is_note_on: bool,
}

fn parse_midi_file(path: &str) -> Result<Vec<TimedEvent>> {
    let data = fs::read(path)?;
    let smf = Smf::parse(&data)?;
    
    let ticks_per_beat = match smf.header.timing {
        Timing::Metrical(tpb) => tpb.as_int() as f64,
        Timing::Timecode(_, _) => anyhow::bail!("Timecode-based MIDI not supported"),
    };
    
    let microseconds_per_tick = 60_000_000.0 / 120.0 / ticks_per_beat;
    let mut events = Vec::new();
    
    for track in &smf.tracks {
        let mut tick = 0u32;
        for event in track {
            tick += event.delta.as_int();
            if let TrackEventKind::Midi { message, .. } = event.kind {
                let time_micros = (tick as f64 * microseconds_per_tick) as u64;
                match message {
                    midly::MidiMessage::NoteOn { key, vel } => {
                        events.push(TimedEvent {
                            time_micros,
                            note: key.as_int(),
                            velocity: vel.as_int(),
                            is_note_on: vel.as_int() > 0,
                        });
                    }
                    midly::MidiMessage::NoteOff { key, .. } => {
                        events.push(TimedEvent {
                            time_micros,
                            note: key.as_int(),
                            velocity: 0,
                            is_note_on: false,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
    
    events.sort_by_key(|e| e.time_micros);
    Ok(events)
}

async fn play_file(
    sender: &mut MidiSender, 
    events: &[TimedEvent], 
    device_state: &DeviceState
) -> Result<Mode> {
    println!("Playing {} events...", events.len());
    println!("Press 1 = Live mode | 2 = Stop & select new file | ESC = Quit\n");
    
    let mut last_time = 0u64;
    let mut last_on_time: [Option<u64>; 128] = [None; 128];
    let mut pending_off_time: [Option<u64>; 128] = [None; 128];
    let mut pending_offs: BinaryHeap<Reverse<(u64, u8)>> = BinaryHeap::new();
    let mut active_notes: HashSet<u8> = HashSet::new();
    
    let mut key1_pressed = false;
    let mut key2_pressed = false;

    for e in events {
        let keys: Vec<Keycode> = device_state.get_keys();
        
        if keys.contains(&Keycode::Escape) {
            println!("\nESC pressed - Closing connection...");
            return Err(anyhow::anyhow!("User quit"));
        }
        
        if check_mode_switch(&keys, &mut key1_pressed, Keycode::Key1) {
            println!("\nSwitching to Live mode...");
            stop_all_notes(sender, &active_notes).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(Mode::Live);
        }
        
        if check_mode_switch(&keys, &mut key2_pressed, Keycode::Key2) {
            println!("\nStopping playback...");
            stop_all_notes(sender, &active_notes).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            return Ok(Mode::File);
        }

        while let Some(Reverse((t, note))) = pending_offs.peek().copied() {
            if t > e.time_micros {
                break;
            }
            pending_offs.pop();
            if pending_off_time[note as usize] != Some(t) {
                continue;
            }
            pending_off_time[note as usize] = None;
            let delay = t.saturating_sub(last_time);
            if delay > 0 {
                tokio::time::sleep(Duration::from_micros(delay)).await;
            }
            sender.send_event(MidiEvent::NoteOff { note }).await?;
            active_notes.remove(&note);
            last_time = t;
        }

        let delay = e.time_micros.saturating_sub(last_time);
        if delay > 0 {
            tokio::time::sleep(Duration::from_micros(delay)).await;
        }
        last_time = e.time_micros;

        if e.is_note_on {
            let velocity = ((e.velocity as f32 * 1.3).min(127.0).max(55.0)) as u8;
            pending_off_time[e.note as usize] = None;
            last_on_time[e.note as usize] = Some(e.time_micros);
            sender.send_event(MidiEvent::NoteOn { note: e.note, velocity }).await?;
            active_notes.insert(e.note);
        } else {
            let on_time = last_on_time[e.note as usize].unwrap_or(e.time_micros);
            let off_time = e.time_micros.max(on_time + 8_000);

            if off_time > e.time_micros {
                pending_off_time[e.note as usize] = Some(off_time);
                pending_offs.push(Reverse((off_time, e.note)));
            } else {
                sender.send_event(MidiEvent::NoteOff { note: e.note }).await?;
                active_notes.remove(&e.note);
            }
        }
    }

    while let Some(Reverse((t, note))) = pending_offs.pop() {
        if pending_off_time[note as usize] != Some(t) {
            continue;
        }
        pending_off_time[note as usize] = None;
        let delay = t.saturating_sub(last_time);
        if delay > 0 {
            tokio::time::sleep(Duration::from_micros(delay)).await;
        }
        sender.send_event(MidiEvent::NoteOff { note }).await?;
        active_notes.remove(&note);
        last_time = t;
    }

    println!("\nPlayback complete");
    Ok(Mode::File)
}

fn scan_midi_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    
    if let Ok(entries) = fs::read_dir("assets") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("mid") {
                files.push(path);
            }
        }
    }
    
    files.sort();
    files
}

fn select_file_by_name(device_state: &DeviceState) -> Result<Option<PathBuf>> {
    print!("\x1B[2J\x1B[1;1H");
    io::stdout().flush()?;
    
    println!("Press Enter to continue...");
    let mut dummy = String::new();
    io::stdin().read_line(&mut dummy)?;
    
    print!("\x1B[2J\x1B[1;1H");
    io::stdout().flush()?;
    
    let files = scan_midi_files();
    
    if files.is_empty() {
        println!("No MIDI files found in assets/ folder");
        println!("Place .mid files in assets/ to play them");
        return Ok(None);
    }
    
    println!("\nAvailable MIDI files:");
    for file in files.iter() {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        println!("  - {}", name);
    }
    println!("\nType 'back' to return to Live mode | ESC to quit");
    
    loop {
        print!("\nEnter filename: ");
        io::stdout().flush()?;
        
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let input = input.trim();
        
        let keys = device_state.get_keys();
        if keys.contains(&Keycode::Escape) {
            return Err(anyhow::anyhow!("User quit"));
        }
        
        if input.is_empty() {
            continue;
        }
        
        if input.eq_ignore_ascii_case("back") {
            return Ok(None);
        }
        
        for file in &files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if name.to_lowercase().contains(&input.to_lowercase()) {
                return Ok(Some(file.clone()));
            }
        }
        
        println!("File not found. Try again.");
    }
}

async fn midi_device_mode(sender: &mut MidiSender, device_state: &DeviceState) -> Result<Mode> {
    let midi_in = match MidiInput::new("midi-iroh") {
        Ok(m) => m,
        Err(e) => {
            println!("Error: Could not initialize MIDI input: {}", e);
            return Ok(Mode::Live);
        }
    };
    
    let in_ports = midi_in.ports();
    if in_ports.is_empty() {
        println!("\nNo MIDI devices found.");
        println!("Press any key to return to Live mode...");
        tokio::time::sleep(Duration::from_secs(2)).await;
        return Ok(Mode::Live);
    }
    
    println!("\n=== Available MIDI Devices ===");
    for (i, port) in in_ports.iter().enumerate() {
        if let Ok(name) = midi_in.port_name(port) {
            println!("  {} - {}", i + 1, name);
        }
    }
    println!("Type 'back' to return\n");
    print!("Select device: ");
    io::stdout().flush()?;
    
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    let input = input.trim();
    
    if input.to_lowercase() == "back" {
        return Ok(Mode::Live);
    }
    
    let port_index: usize = match input.parse::<usize>() {
        Ok(n) if n > 0 && n <= in_ports.len() => n - 1,
        _ => {
            println!("Invalid selection");
            return Ok(Mode::MidiDevice);
        }
    };
    
    let port = &in_ports[port_index];
    let port_name = midi_in.port_name(port).unwrap_or_else(|_| "Unknown".to_string());
    
    println!("\nConnected to: {}", port_name);
    println!("Press 1 = Live | 2 = File | ESC = Quit\n");
    
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<MidiEvent>();
    
    let _conn = match midi_in.connect(
        port,
        "midi-iroh-input",
        move |_timestamp, message, _| {
            if message.len() >= 3 {
                let status = message[0] & 0xF0;
                let note = message[1];
                let velocity = message[2];
                
                let event = match status {
                    0x90 if velocity > 0 => Some(MidiEvent::NoteOn { note, velocity }),
                    0x90 | 0x80 => Some(MidiEvent::NoteOff { note }),
                    _ => None,
                };
                
                if let Some(e) = event {
                    let _ = tx.send(e);
                }
            }
        },
        (),
    ) {
        Ok(conn) => conn,
        Err(e) => {
            println!("Error connecting to MIDI device: {}", e);
            return Ok(Mode::Live);
        }
    };
    
    let mut key1_pressed = false;
    let mut key2_pressed = false;
    
    loop {
        tokio::select! {
            Some(event) = rx.recv() => {
                sender.send_event(event).await?;
            }
            _ = tokio::time::sleep(Duration::from_millis(10)) => {
                let keys: Vec<Keycode> = device_state.get_keys();
                
                if keys.contains(&Keycode::Escape) {
                    println!("\nESC pressed - Closing connection...");
                    return Err(anyhow::anyhow!("User quit"));
                }
                
                if check_mode_switch(&keys, &mut key1_pressed, Keycode::Key1) {
                    println!("\nSwitching to Live mode...");
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    return Ok(Mode::Live);
                }
                
                if check_mode_switch(&keys, &mut key2_pressed, Keycode::Key2) {
                    println!("\nSwitching to File mode...");
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    return Ok(Mode::File);
                }
            }
        }
    }
}

async fn file_mode(sender: &mut MidiSender, device_state: &DeviceState) -> Result<Mode> {
    loop {
        let file_path = match select_file_by_name(device_state)? {
            Some(p) => p,
            None => return Ok(Mode::Live),
        };
        
        let filename = file_path.file_name().unwrap_or_default().to_string_lossy();
        println!("\nLoading {}...", filename);
        
        match parse_midi_file(file_path.to_str().unwrap()) {
            Ok(events) => {
                println!("Loaded {} events\n", events.len());
                let mode = play_file(sender, &events, device_state).await?;
                if mode == Mode::Live {
                    return Ok(Mode::Live);
                }
            }
            Err(e) => {
                println!("Error loading file: {}", e);
                continue;
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    
    if args.len() < 2 {
        println!("Usage: midi-sender <ticket>");
        return Ok(());
    }

    println!("MIDI Sender");
    println!("Connecting...");
    
    let mut sender = MidiSender::connect(&args[1]).await?;
    println!("Connected!\n");
    
    let device_state = DeviceState::new();
    
    println!("=== MIDI Sender Menu ===");
    println!("  1 - Live Keyboard");
    println!("  2 - Play MIDI File");
    println!("  3 - MIDI Device Input");
    println!("  ESC - Quit");
    println!("========================");
    print!("Choice: ");
    io::stdout().flush()?;
    
    let mut choice = String::new();
    io::stdin().read_line(&mut choice)?;
    
    let mut current_mode = match choice.trim() {
        "1" => {
            println!("\nLive Keyboard Mode");
            println!("Layout: Q W E R T Z U I / A S D F G H J K");
            println!("Press 2 = File | 3 = MIDI Device | ESC = Quit\n");
            Mode::Live
        },
        "2" => Mode::File,
        "3" => Mode::MidiDevice,
        _ => {
            println!("Invalid choice, defaulting to Live mode");
            Mode::Live
        }
    };
    
    loop {
        current_mode = match current_mode {
            Mode::Live => {
                match live_keyboard_mode(&mut sender, &device_state).await {
                    Ok(mode) => mode,
                    Err(_) => break,
                }
            },
            Mode::File => {
                match file_mode(&mut sender, &device_state).await {
                    Ok(mode) => mode,
                    Err(_) => break,
                }
            },
            Mode::MidiDevice => {
                match midi_device_mode(&mut sender, &device_state).await {
                    Ok(mode) => mode,
                    Err(_) => break,
                }
            }
        };
    }
    
    println!("Goodbye!");
    sender.close().await?;
    
    Ok(())
}
