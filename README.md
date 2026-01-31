# Distributed Music Synthesis over Iroh

Peer-to-peer music collaboration system enabling real-time jamming over the internet using Iroh networking, OSC/MIDI protocols, and audio synthesis.

## Features

- P2P networking with automatic NAT traversal
- Multiple inputs: keyboard, MIDI files, MIDI devices
- Custom waveform synthesis + optional SoundFont rendering
- Bidirectional mode for collaborative jam sessions
- End-to-end encrypted via QUIC
- Cross-platform (Windows, macOS, Linux)

## Quick Start

```bash
cargo build --release
```


### OSC
**1. Start receiver:**
```bash
cargo run --release --bin osc-receiver
# Copy the ticket that appears
```

**2. Connect with sender:**
```bash
cargo run --release --bin osc-sender "<ticket>"
```

### MIDI
**1. Start receiver:**
```bash
cargo run --release --bin midi-receiver
# Copy the ticket that appears
```

**2. Connect with sender:**
```bash
cargo run --release --bin midi-sender "<ticket>"
# Options: MIDI playback (place .mid files in assets/) or connect to MIDI output device
```

### Peer Mode (Bidirectional)
**1. Start host:**
```bash
cargo run --release --bin osc-peer host
# Copy the ticket that appears
```

**2. Connect peer:**
```bash
cargo run --release --bin osc-peer connect "<ticket>"
```


## Keyboard Controls

**Notes:**
- `A S D F G H J K` - Lower octave (C4-C5)
- `Q W E R T Y U I` - Upper octave (C5-C6)

**Instruments:**
- `1-4` - Custom synths (Piano, Organ, Strings, Bass)
- `1-8` - SoundFont instruments (requires SoundFont setup)

**Controls:**
- `O/L` - Octave up/down
- `M/N` - Volume up/down
- `ESC` - Quit

## SoundFont Setup (Optional)

For realistic instruments (keys 1-8):

1. Download a SoundFont ([FluidR3_GM.sf2](https://member.keymusician.com/Member/FluidR3_GM/))
2. Place in `assets/`
3. Build with SoundFont support:
```bash
cargo build --release --features soundfont
```
