use anyhow::Result;
use device_query::{DeviceQuery, DeviceState, Keycode};
use iroh::Endpoint;
use midi_iroh::{InstrumentPatch, OscTicket, ALPN};
use rosc::{encoder, OscMessage, OscPacket, OscType};
use std::collections::HashSet;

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

    println!("Connecting to receiver...");

    let endpoint = Endpoint::builder().bind().await?;

    let ticket = OscTicket::from_string(&args[1])?;
    let connection = endpoint.connect(ticket.node_addr, ALPN).await?;

    let mut current_instrument = InstrumentPatch::PIANO;

    println!("Connected! Start playing!");
    print_usage();
    println!("\nCurrent instrument: {}", instrument_name(current_instrument.to_index()));
    println!("\nPress ESC to quit\n");

    let (mut send, _recv) = connection.open_bi().await?;

    let device_state = DeviceState::new();
    let mut pressed_keys: HashSet<Keycode> = HashSet::new();
    let mut instrument_keys: HashSet<Keycode> = HashSet::new();
    let mut octave_keys: HashSet<Keycode> = HashSet::new();
    let mut octave_offset: i32 = 0;  // Range: -2 to +2 (5 octaves total)
    let mut volume_keys: HashSet<Keycode> = HashSet::new();
    let mut velocity: i32 = 100;  // Range: 0 to 127 (MIDI velocity)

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
                        println!("Octave: {}", 
                            if octave_offset > 0 { format!("+{}", octave_offset) } else { octave_offset.to_string() });
                        octave_keys.insert(*key);
                    }
                    Keycode::L if octave_offset > -2 => {
                        octave_offset -= 1;
                        println!("Octave: {}", 
                            if octave_offset > 0 { format!("+{}", octave_offset) } else { octave_offset.to_string() });
                        octave_keys.insert(*key);
                    }
                    _ => {}
                }
            }
        }

        // Check for volume changes (M = up, N = down)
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
                            OscType::Int(100),
                            OscType::Int(current_instrument.to_index()),
                        ],
                    };

                    let packet = OscPacket::Message(msg);
                    let encoded = encoder::encode(&packet)?;
                    send.write_all(&encoded).await?;
                }
                pressed_keys.insert(*key);
            }
        }

        // Find released keys
        let current_keys: HashSet<Keycode> = keys.into_iter().collect();
        let released: Vec<Keycode> = pressed_keys.difference(&current_keys).copied().collect();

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
                send.write_all(&encoded).await?;
            }
            pressed_keys.remove(&key);
        }

        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
    }

    send.finish()?;
    Ok(())
}

fn print_usage() {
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
}
