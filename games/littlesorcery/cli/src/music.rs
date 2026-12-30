//! Golden Age Japanese PC RPG FM Original Soundtrack (`LSA2`) Composer,
//! JSON Authoring Converter & Real-Engine WAV Renderer (LS-8).
//!
//! 100% original compositions inspired by 1988–1994 PC-88/98/X68000/Mega Drive
//! action RPG FM soundtracks (OPN/OPNA/OPM/OPN2 aesthetics):
//! - 8 full multi-section BGM tracks (52–66s loops) sharing a recurring Main Leitmotif
//!   across Track 01 (Title), Track 07 (Final Boss), and Track 08 (Ending)
//! - 6 distinct gameplay jingles (Ability, Item, Secret, Boss Defeated, Scenario Clear, Game Over)
//! - All 17 instrument presets exercised across the soundtrack
//! - Editable JSON soundtrack export/import (`ost/soundtrack.json`) so scenario authors
//!   can compose or replace tracks without recompiling the engine.

use crate::json::Json;
use littlesorcery_fm::{
    AUDIO_MAGIC, AudioBank, AudioMixer, CMD_END, CMD_INST, CMD_PAN, CMD_PORTA, CMD_VIB, CMD_VOL,
    INST_BELL, INST_CHOIR_PAD, INST_CYMBAL, INST_ELECTRIC_PIANO, INST_FM_BRASS,
    INST_FM_FINGER_BASS, INST_FM_GUITAR, INST_FM_LEAD, INST_FM_SLAP_BASS, INST_HARPSICHORD,
    INST_HIHAT, INST_KICK, INST_ORGAN, INST_PSG_LEAD, INST_SNARE, INST_SYNTH_STRINGS, INST_TOM,
    NUM_CHANNELS, SONG_ENTRY_BYTES,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

// Note indices: C2 = 1 .. B8 = 84; 0 = rest.
const fn n(oct: u8, semi: u8) -> u8 {
    (oct - 2) * 12 + semi + 1
}

const R: u8 = 0;
const C2: u8 = n(2, 0);
const CS2: u8 = n(2, 1);
const D2: u8 = n(2, 2);
const DS2: u8 = n(2, 3);
const E2: u8 = n(2, 4);
const F2: u8 = n(2, 5);
const FS2: u8 = n(2, 6);
const G2: u8 = n(2, 7);
const GS2: u8 = n(2, 8);
const A2: u8 = n(2, 9);
const AS2: u8 = n(2, 10);
const B2: u8 = n(2, 11);

const C3: u8 = n(3, 0);
#[allow(dead_code)]
const CS3: u8 = n(3, 1);
const D3: u8 = n(3, 2);
#[allow(dead_code)]
const DS3: u8 = n(3, 3);
const E3: u8 = n(3, 4);
const F3: u8 = n(3, 5);
const FS3: u8 = n(3, 6);
const G3: u8 = n(3, 7);
const GS3: u8 = n(3, 8);
const A3: u8 = n(3, 9);
const AS3: u8 = n(3, 10);
const B3: u8 = n(3, 11);

const C4: u8 = n(4, 0);
const CS4: u8 = n(4, 1);
const D4: u8 = n(4, 2);
const DS4: u8 = n(4, 3);
const E4: u8 = n(4, 4);
const F4: u8 = n(4, 5);
const FS4: u8 = n(4, 6);
const G4: u8 = n(4, 7);
const GS4: u8 = n(4, 8);
const A4: u8 = n(4, 9);
const AS4: u8 = n(4, 10);
const B4: u8 = n(4, 11);

const C5: u8 = n(5, 0);
const CS5: u8 = n(5, 1);
const D5: u8 = n(5, 2);
const DS5: u8 = n(5, 3);
const E5: u8 = n(5, 4);
const F5: u8 = n(5, 5);
const FS5: u8 = n(5, 6);
const G5: u8 = n(5, 7);
const GS5: u8 = n(5, 8);
const A5: u8 = n(5, 9);
const AS5: u8 = n(5, 10);
const B5: u8 = n(5, 11);
const C6: u8 = n(6, 0);
const D6: u8 = n(6, 2);

/// Tie / legato duration modifier (bit 7).
const fn tie(d: u8) -> u8 {
    d | 0x80
}

/// Convert BPM (quarter notes per minute) to 16 kHz samples per 16th-note step.
const fn bpm_to_step(bpm: u32) -> u16 {
    (16_000 * 60 / (bpm * 4)) as u16
}

/// Metadata for each track in the official soundtrack (for WAV export & reports).
pub struct TrackInfo {
    pub id: u8,
    pub slug: &'static str,
    pub title: &'static str,
    #[allow(dead_code)]
    pub usage: &'static str,
    pub loops: bool,
}

pub const OST_TRACKS: [TrackInfo; 14] = [
    TrackInfo { id: 0,  slug: "01-overture-of-the-lost-realm",  title: "Overture of the Lost Realm",  usage: "Title",          loops: true },
    TrackInfo { id: 1,  slug: "02-a-village-beyond-time",       title: "A Village Beyond Time",       usage: "Village",        loops: true },
    TrackInfo { id: 2,  slug: "03-through-the-whispering-woods",title: "Through the Whispering Woods",usage: "Woods",          loops: true },
    TrackInfo { id: 3,  slug: "04-echoes-beneath-the-earth",    title: "Echoes Beneath the Earth",    usage: "Aqueduct",       loops: true },
    TrackInfo { id: 4,  slug: "05-sanctuary-of-the-ancients",   title: "Sanctuary of the Ancients",   usage: "Sanctuary",      loops: true },
    TrackInfo { id: 5,  slug: "06-trial-of-the-guardian",       title: "Trial of the Guardian",       usage: "Mini-Boss",      loops: true },
    TrackInfo { id: 6,  slug: "07-the-last-seal",               title: "The Last Seal",               usage: "Final Boss",     loops: true },
    TrackInfo { id: 7,  slug: "08-beyond-the-forgotten-sky",    title: "Beyond the Forgotten Sky",    usage: "Ending",         loops: true },
    TrackInfo { id: 8,  slug: "jingle-01-ability",              title: "Ability Acquired",            usage: "Jingle",         loops: false },
    TrackInfo { id: 9,  slug: "jingle-02-item",                 title: "Item Discovered",             usage: "Jingle",         loops: false },
    TrackInfo { id: 10, slug: "jingle-03-secret",               title: "Secret Room Found",           usage: "Jingle",         loops: false },
    TrackInfo { id: 11, slug: "jingle-04-boss-defeated",        title: "Boss Defeated",               usage: "Jingle",         loops: false },
    TrackInfo { id: 12, slug: "jingle-05-scenario-clear",       title: "Scenario Clear",              usage: "Jingle",         loops: false },
    TrackInfo { id: 13, slug: "jingle-06-game-over",            title: "Game Over",                   usage: "Jingle",         loops: false },
];

#[derive(Clone, Debug)]
pub struct OrderEntry {
    pub pat: u16,
    pub transpose: i8,
    pub inst: u8, // 0xFF = keep pattern's inst
}

#[derive(Clone, Debug)]
pub struct SongBuilder {
    pub name: String,
    pub step_samples: u16,
    pub loops: bool,
    pub loop_orders: [u8; NUM_CHANNELS],
    pub channels: [Vec<OrderEntry>; NUM_CHANNELS],
}

pub struct BankBuilder {
    patterns: Vec<Vec<u8>>,
    pat_dedup: HashMap<Vec<u8>, u16>,
    songs: Vec<SongBuilder>,
}

impl BankBuilder {
    fn new() -> Self {
        Self {
            patterns: Vec::new(),
            pat_dedup: HashMap::new(),
            songs: Vec::new(),
        }
    }

    /// Intern a raw command stream (terminated with `CMD_END`) and return its pattern ID.
    fn intern_pat(&mut self, mut bytes: Vec<u8>) -> u16 {
        if bytes.last().copied() != Some(CMD_END) {
            bytes.push(CMD_END);
        }
        if let Some(&id) = self.pat_dedup.get(&bytes) {
            return id;
        }
        let id = self.patterns.len() as u16;
        self.pat_dedup.insert(bytes.clone(), id);
        self.patterns.push(bytes);
        id
    }

    /// Helper: build a melodic pattern with header commands (inst, vol, pan, vib, porta) + notes.
    fn pat(&mut self, inst: u8, vol: u8, pan: u8, vib: u8, porta: u8, notes: &[(u8, u8)]) -> u16 {
        let mut b = Vec::with_capacity(notes.len() * 2 + 12);
        if inst != 0xFF {
            b.push(CMD_INST);
            b.push(inst);
        }
        b.push(CMD_VOL);
        b.push(vol);
        b.push(CMD_PAN);
        b.push(pan);
        b.push(CMD_VIB);
        b.push(vib);
        b.push(CMD_PORTA);
        b.push(porta);
        for &(note, dur) in notes {
            b.push(note);
            b.push(dur);
        }
        b.push(CMD_END);
        self.intern_pat(b)
    }

    /// Helper: 1-bar rest (16 steps).
    fn rest_bar(&mut self) -> u16 {
        self.intern_pat(vec![R, 16, CMD_END])
    }

    /// Helper: 4-bar rest (64 steps).
    fn rest_4bars(&mut self) -> u16 {
        self.intern_pat(vec![R, 64, CMD_END])
    }

    /// Helper: build a 1-bar 16th-note driving FM Slap/Finger bassline over a root/fifth/octave motif.
    fn bass_16th(&mut self, inst: u8, vol: u8, root: u8, style: u8) -> u16 {
        let oct = root + 12;
        let fifth = root + 7;
        let seventh = root + 10;
        let notes: [(u8, u8); 16] = match style {
            // Classic Ys/Falcom galloping 16th slap bass
            0 => [
                (root, 1), (root, 1), (oct, 1), (root, 1),
                (fifth, 1), (root, 1), (oct, 1), (seventh, 1),
                (root, 1), (root, 1), (oct, 1), (root, 1),
                (seventh, 1), (oct, 1), (fifth, 1), (root, 1),
            ],
            // Syncopated fusion slap groove (Sorcerian / The Scheme)
            1 => [
                (root, 2), (oct, 1), (root, 1),
                (R, 1), (root, 1), (seventh, 1), (oct, 1),
                (root, 1), (fifth, 1), (oct, 2),
                (root, 1), (seventh, 1), (fifth, 1), (oct, 1),
                (R, 0), (R, 0),
            ],
            // Heavy prog-rock octave pump
            2 => [
                (root, 1), (oct, 1), (root, 1), (oct, 1),
                (root, 1), (fifth, 1), (oct, 1), (root, 1),
                (root, 1), (oct, 1), (seventh, 1), (oct, 1),
                (fifth, 1), (root, 1), (fifth, 1), (oct, 1),
            ],
            // Warm pastoral 8th-note finger bass (8 pairs of 2)
            _ => [
                (root, 2), (fifth, 2), (oct, 2), (fifth, 2),
                (root, 2), (fifth, 2), (seventh, 2), (fifth, 2),
                (R, 0), (R, 0), (R, 0), (R, 0), (R, 0), (R, 0), (R, 0), (R, 0),
            ],
        };
        let slice: Vec<(u8, u8)> = notes.into_iter().filter(|&(_, d)| d > 0).collect();
        self.pat(inst, vol, 8, 0, 0, &slice)
    }

    /// Helper: build a 1-bar 16th-note cascading arpeggio over a 4-note chord `(c0, c1, c2, c3)`.
    fn arp_bar(&mut self, inst: u8, vol: u8, pan: u8, c: [u8; 4], pattern_kind: u8) -> u16 {
        let seq: [(u8, u8); 16] = match pattern_kind {
            // Up-down shimmering 16th harp/epiano/harpsichord
            0 => [
                (c[0], 1), (c[1], 1), (c[2], 1), (c[3], 1),
                (c[2], 1), (c[1], 1), (c[0], 1), (c[1], 1),
                (c[2], 1), (c[3], 1), (c[2], 1), (c[1], 1),
                (c[0], 1), (c[2], 1), (c[3], 1), (c[2], 1),
            ],
            // Baroque broken triad 16ths
            1 => [
                (c[0], 1), (c[2], 1), (c[1], 1), (c[3], 1),
                (c[2], 1), (c[0], 1), (c[3], 1), (c[2], 1),
                (c[1], 1), (c[3], 1), (c[2], 1), (c[0], 1),
                (c[1], 1), (c[2], 1), (c[3], 1), (c[1], 1),
            ],
            // Syncopated 8th/16th rock rhythm chord stabs
            _ => [
                (c[0], 2), (c[2], 1), (c[1], 1),
                (c[3], 2), (c[2], 2),
                (c[0], 1), (c[1], 1), (c[2], 2),
                (c[3], 2), (c[2], 2),
                (R, 0), (R, 0), (R, 0), (R, 0), (R, 0), (R, 0),
            ],
        };
        let slice: Vec<(u8, u8)> = seq.into_iter().filter(|&(_, d)| d > 0).collect();
        self.pat(inst, vol, pan, 0, 0, &slice)
    }

    /// Helper: build a 1-bar drum kick+tom pattern (Ch6).
    fn drum_low_bar(&mut self, style: u8) -> u16 {
        let mut b = vec![CMD_PAN, 8, CMD_VIB, 0, CMD_PORTA, 0];
        let mut push_hit = |inst: u8, vol: u8, note: u8, dur: u8| {
            b.push(CMD_INST); b.push(inst);
            b.push(CMD_VOL);  b.push(vol);
            b.push(note);     b.push(dur);
        };
        match style {
            // 0: Driving rock kick groove (16 steps)
            0 => {
                push_hit(INST_KICK, 118, C3, 4);
                push_hit(INST_KICK, 108, C3, 2);
                push_hit(INST_KICK, 116, C3, 4);
                push_hit(INST_KICK, 110, C3, 3);
                push_hit(INST_KICK, 118, C3, 3);
            }
            // 1: Double-kick boss assault
            1 => {
                push_hit(INST_KICK, 120, C3, 2);
                push_hit(INST_KICK, 112, C3, 2);
                push_hit(INST_KICK, 118, C3, 2);
                push_hit(INST_KICK, 110, C3, 2);
                push_hit(INST_KICK, 120, C3, 2);
                push_hit(INST_KICK, 112, C3, 2);
                push_hit(INST_KICK, 118, C3, 1);
                push_hit(INST_KICK, 110, C3, 1);
                push_hit(INST_KICK, 120, C3, 2);
            }
            // 2: Epic tom fill turnaround (bar 8 / bar 16)
            2 => {
                push_hit(INST_KICK, 118, C3, 4);
                push_hit(INST_TOM, 116, G3, 2);
                push_hit(INST_TOM, 114, F3, 2);
                push_hit(INST_TOM, 116, D3, 2);
                push_hit(INST_TOM, 118, C3, 2);
                push_hit(INST_TOM, 120, A2, 2);
                push_hit(INST_KICK, 122, C3, 2);
            }
            // 3: Gentle pastoral pulse
            3 => {
                push_hit(INST_KICK, 82, C3, 8);
                push_hit(INST_KICK, 74, C3, 4);
                push_hit(INST_KICK, 78, C3, 4);
            }
            // 4: Syncopated aqueduct fusion groove
            _ => {
                push_hit(INST_KICK, 110, C3, 3);
                push_hit(INST_KICK, 98, C3, 3);
                push_hit(INST_KICK, 112, C3, 4);
                push_hit(INST_KICK, 102, C3, 2);
                push_hit(INST_TOM, 96, E3, 2);
                push_hit(INST_TOM, 98, C3, 2);
            }
        }
        b.push(CMD_END);
        self.intern_pat(b)
    }

    /// Helper: build a 1-bar snare + hi-hat + cymbal pattern (Ch7).
    fn drum_high_bar(&mut self, style: u8) -> u16 {
        let mut b = vec![CMD_PAN, 9, CMD_VIB, 0, CMD_PORTA, 0];
        let mut push_hit = |inst: u8, vol: u8, note: u8, dur: u8| {
            b.push(CMD_INST); b.push(inst);
            b.push(CMD_VOL);  b.push(vol);
            b.push(note);     b.push(dur);
        };
        match style {
            // 0: Classic PC-88/98 rock beat (HH + Snare on 2 & 4)
            0 => {
                push_hit(INST_HIHAT, 74, C5, 2);
                push_hit(INST_HIHAT, 64, C5, 2);
                push_hit(INST_SNARE, 112, C4, 2);
                push_hit(INST_HIHAT, 72, C5, 2);
                push_hit(INST_HIHAT, 76, C5, 2);
                push_hit(INST_HIHAT, 66, C5, 2);
                push_hit(INST_SNARE, 114, C4, 2);
                push_hit(INST_HIHAT, 78, C5, 2);
            }
            // 1: Crash cymbal opening bar + rock groove
            1 => {
                push_hit(INST_CYMBAL, 96, C5, 4);
                push_hit(INST_SNARE, 114, C4, 2);
                push_hit(INST_HIHAT, 72, C5, 2);
                push_hit(INST_HIHAT, 76, C5, 2);
                push_hit(INST_HIHAT, 68, C5, 2);
                push_hit(INST_SNARE, 116, C4, 2);
                push_hit(INST_HIHAT, 76, C5, 2);
            }
            // 2: Snare roll fill bar
            2 => {
                push_hit(INST_HIHAT, 74, C5, 2);
                push_hit(INST_HIHAT, 68, C5, 2);
                push_hit(INST_SNARE, 112, C4, 2);
                push_hit(INST_SNARE, 98, C4, 2);
                push_hit(INST_SNARE, 108, C4, 2);
                push_hit(INST_SNARE, 114, C4, 2);
                push_hit(INST_SNARE, 118, C4, 1);
                push_hit(INST_SNARE, 118, C4, 1);
                push_hit(INST_CYMBAL, 94, C5, 2);
            }
            // 3: Soft village shaker / light brush
            3 => {
                push_hit(INST_HIHAT, 48, C5, 4);
                push_hit(INST_SNARE, 66, C4, 4);
                push_hit(INST_HIHAT, 48, C5, 4);
                push_hit(INST_SNARE, 70, C4, 4);
            }
            // 4: Driving 16th hi-hat boss fury
            _ => {
                push_hit(INST_HIHAT, 78, C5, 1);
                push_hit(INST_HIHAT, 58, C5, 1);
                push_hit(INST_HIHAT, 76, C5, 1);
                push_hit(INST_HIHAT, 60, C5, 1);
                push_hit(INST_SNARE, 118, C4, 2);
                push_hit(INST_HIHAT, 74, C5, 1);
                push_hit(INST_HIHAT, 60, C5, 1);
                push_hit(INST_HIHAT, 78, C5, 1);
                push_hit(INST_HIHAT, 58, C5, 1);
                push_hit(INST_HIHAT, 76, C5, 1);
                push_hit(INST_HIHAT, 60, C5, 1);
                push_hit(INST_SNARE, 120, C4, 2);
                push_hit(INST_SNARE, 96, C4, 1);
                push_hit(INST_HIHAT, 76, C5, 1);
            }
        }
        b.push(CMD_END);
        self.intern_pat(b)
    }

    fn pat_steps(&self, pid: u16) -> usize {
        let p = &self.patterns[usize::from(pid)];
        let mut i = 0;
        let mut total = 0usize;
        while i < p.len() {
            let op = p[i];
            if op == CMD_END {
                break;
            }
            let arg = p[i + 1];
            if op <= 84 {
                total += usize::from(arg & 0x7F);
            }
            i += 2;
        }
        total
    }

    fn push_song(&mut self, song: SongBuilder) {
        // Verify all non-empty channels have identical total step length and identical loop-point offset!
        let mut expected_total: Option<usize> = None;
        let mut expected_loop_steps: Option<usize> = None;
        for c in 0..NUM_CHANNELS {
            if song.channels[c].is_empty() {
                continue;
            }
            let total: usize = song.channels[c].iter().map(|e| self.pat_steps(e.pat)).sum();
            let lo = usize::from(song.loop_orders[c]);
            let loop_steps: usize = song.channels[c][..lo].iter().map(|e| self.pat_steps(e.pat)).sum();
            if let Some(exp) = expected_total {
                assert_eq!(
                    total, exp,
                    "song '{}' ch{c} step mismatch ({total} != {exp})",
                    song.name
                );
            } else {
                expected_total = Some(total);
            }
            if song.loops {
                if let Some(exp_l) = expected_loop_steps {
                    assert_eq!(
                        loop_steps, exp_l,
                        "song '{}' ch{c} loop-point step mismatch ({loop_steps} != {exp_l})",
                        song.name
                    );
                } else {
                    expected_loop_steps = Some(loop_steps);
                }
            }
        }
        self.songs.push(song);
    }

    fn encode(&self) -> Vec<u8> {
        let song_count = self.songs.len();
        let pat_count = self.patterns.len();
        let song_table_end = 16 + song_count * SONG_ENTRY_BYTES;

        let mut out = vec![0u8; song_table_end];
        let mut song_offsets: Vec<[u32; NUM_CHANNELS + 1]> = Vec::with_capacity(song_count);

        for s in &self.songs {
            let mut offs = [0u32; NUM_CHANNELS + 1];
            for c in 0..NUM_CHANNELS {
                offs[c] = out.len() as u32;
                for e in &s.channels[c] {
                    out.extend_from_slice(&e.pat.to_le_bytes());
                    out.push(e.transpose as u8);
                    out.push(e.inst);
                }
            }
            offs[NUM_CHANNELS] = out.len() as u32;
            song_offsets.push(offs);
        }

        while out.len() % 4 != 0 {
            out.push(0);
        }
        let pat_dir_off = out.len() as u32;
        out.resize(out.len() + (pat_count + 1) * 4, 0);

        for (i, pat) in self.patterns.iter().enumerate() {
            let p_off = out.len() as u32;
            let d = pat_dir_off as usize + i * 4;
            out[d..d + 4].copy_from_slice(&p_off.to_le_bytes());
            out.extend_from_slice(pat);
        }
        let pat_end = out.len() as u32;
        let d_last = pat_dir_off as usize + pat_count * 4;
        out[d_last..d_last + 4].copy_from_slice(&pat_end.to_le_bytes());

        // Write song table
        for (i, s) in self.songs.iter().enumerate() {
            let base = 16 + i * SONG_ENTRY_BYTES;
            out[base..base + 2].copy_from_slice(&s.step_samples.to_le_bytes());
            out[base + 2] = u8::from(s.loops);
            out[base + 3] = 0;
            for c in 0..=NUM_CHANNELS {
                out[base + 4 + c * 4..base + 8 + c * 4]
                    .copy_from_slice(&song_offsets[i][c].to_le_bytes());
            }
            out[base + 40..base + 48].copy_from_slice(&s.loop_orders);
        }

        // Write header
        let total = out.len() as u32;
        out[0..4].copy_from_slice(&AUDIO_MAGIC);
        out[4..6].copy_from_slice(&(song_count as u16).to_le_bytes());
        out[6..8].copy_from_slice(&(pat_count as u16).to_le_bytes());
        out[8..12].copy_from_slice(&pat_dir_off.to_le_bytes());
        out[12..16].copy_from_slice(&total.to_le_bytes());

        assert!(
            AudioBank::validate(&out),
            "compiled LSA2 bank must pass strict validator"
        );
        out
    }
}

fn oe(pat: u16, transpose: i8, inst: u8) -> OrderEntry {
    OrderEntry { pat, transpose, inst }
}

fn o(pat: u16) -> OrderEntry {
    OrderEntry { pat, transpose: 0, inst: 0xFF }
}

fn ot(pat: u16, tr: i8) -> OrderEntry {
    OrderEntry { pat, transpose: tr, inst: 0xFF }
}

fn oi(pat: u16, inst: u8) -> OrderEntry {
    OrderEntry { pat, transpose: 0, inst }
}

/// Build the complete 14-track LittleSorcery Original Soundtrack (`BankBuilder`).
pub fn build_ost_builder() -> BankBuilder {
    let mut b = BankBuilder::new();
    let r1 = b.rest_bar();
    let r4 = b.rest_4bars();

    // Shared drum groove building blocks
    let dk_rock = b.drum_low_bar(0);
    let dk_boss = b.drum_low_bar(1);
    let dk_fill = b.drum_low_bar(2);
    let dk_soft = b.drum_low_bar(3);
    let dk_sync = b.drum_low_bar(4);

    let dh_rock = b.drum_high_bar(0);
    let dh_crsh = b.drum_high_bar(1);
    let dh_fill = b.drum_high_bar(2);
    let dh_soft = b.drum_high_bar(3);
    let dh_boss = b.drum_high_bar(4);

    // =========================================================================
    // TRACK 01: Overture of the Lost Realm (Title — D minor -> F -> Bb -> A7)
    // 124 BPM, 32 bars (~61.9s), Intro (4 bars) + Loop (28 bars)
    // Establishes the iconic 4-bar MAIN LEITMOTIF!
    // =========================================================================
    {
        // Intro 4 bars: regal brass fanfare + harpsichord cascade + choir pad
        let t1_intro_lead = b.pat(INST_FM_BRASS, 118, 7, 4, 0, &[
            (D4, 4), (A4, 4), (F4, 4), (G4, 4),
            (A4, 6), (G4, 2), (F4, 4), (E4, 4),
            (D4, 4), (E4, 4), (F4, 4), (A4, 4),
            (A4, 8), (CS5, 4), (A4, 4),
        ]);
        // Section A (8 bars): Main Leitmotif on FM Lead (D minor noble hero theme)
        let t1_a1 = b.pat(INST_FM_LEAD, 122, 6, 5, 2, &[
            // Bar 1-2: Signature LittleSorcery Leitmotif!
            (D4, 3), (F4, 1), (A4, 4), (G4, 2), (F4, 2), (E4, 4),
            (D4, 2), (E4, 2), (F4, 2), (A4, 2), (D5, 6), (C5, 2),
            // Bar 3-4: Yearning ascent & baroque cadence
            (AS4, 3), (A4, 1), (G4, 2), (F4, 2), (G4, 2), (A4, 2), (E4, 4),
            (F4, 3), (E4, 1), (D4, 2), (CS4, 2), (E4, 8),
        ]);
        let t1_a2 = b.pat(INST_FM_LEAD, 124, 6, 6, 2, &[
            (D4, 3), (F4, 1), (A4, 4), (G4, 2), (A4, 2), (C5, 4),
            (D5, 3), (E5, 1), (F5, 4), (E5, 2), (D5, 2), (C5, 4),
            (AS4, 2), (D5, 2), (C5, 2), (A4, 2), (G4, 2), (AS4, 2), (A4, 2), (G4, 2),
            (A4, 4), (E4, 4), (D4, 8),
        ]);
        // Section B (8 bars): Modulation to F Major -> Bb Major (soaring hope)
        let t1_b1 = b.pat(INST_FM_BRASS, 120, 7, 4, 0, &[
            (F4, 3), (A4, 1), (C5, 4), (AS4, 2), (A4, 2), (G4, 4),
            (A4, 2), (C5, 2), (F5, 4), (E5, 2), (D5, 2), (C5, 4),
            (D5, 3), (C5, 1), (AS4, 2), (A4, 2), (G4, 2), (F4, 2), (G4, 4),
            (A4, 6), (G4, 2), (A4, 8),
        ]);
        let t1_b2 = b.pat(INST_FM_LEAD, 124, 6, 6, 2, &[
            (AS4, 3), (D5, 1), (F5, 4), (E5, 2), (D5, 2), (C5, 4),
            (A4, 2), (C5, 2), (E5, 4), (D5, 2), (C5, 2), (A4, 4),
            (G4, 2), (AS4, 2), (D5, 4), (C5, 2), (AS4, 2), (A4, 2), (G4, 2),
            (A4, 6), (CS5, 2), (E5, 8),
        ]);
        // Section C (8 bars): Dramatic Organ/Guitar prog bridge -> Leitmotif climax
        let t1_c1 = b.pat(INST_FM_GUITAR, 118, 5, 5, 0, &[
            (D5, 2), (C5, 1), (AS4, 1), (A4, 2), (G4, 2), (F4, 2), (G4, 2), (A4, 4),
            (AS4, 2), (A4, 1), (G4, 1), (F4, 2), (E4, 2), (G4, 4), (CS5, 4),
            (D5, 2), (F5, 2), (E5, 2), (D5, 2), (C5, 2), (AS4, 2), (A4, 4),
            (G4, 2), (A4, 2), (AS4, 2), (G4, 2), (A4, 8),
        ]);
        let t1_c2 = b.pat(INST_FM_LEAD, 126, 6, 6, 2, &[
            (D5, 3), (F5, 1), (A5, 4), (G5, 2), (F5, 2), (E5, 4),
            (D5, 2), (E5, 2), (F5, 2), (A5, 2), (G5, 4), (E5, 4),
            (F5, 2), (E5, 2), (D5, 2), (C5, 2), (AS4, 2), (A4, 2), (G4, 2), (F4, 2),
            (E4, 4), (A4, 4), (D4, 8),
        ]);
        // Bridge turnaround (4 bars)
        let t1_br = b.pat(INST_FM_BRASS, 116, 7, 4, 0, &[
            (AS4, 4), (A4, 4), (G4, 4), (F4, 4),
            (E4, 4), (G4, 4), (A4, 4), (CS5, 4),
            (D5, 4), (C5, 4), (AS4, 4), (A4, 4),
            (G4, 4), (E4, 4), (A4, 8),
        ]);

        // Counter-melody / Brass harmonies
        let t1_h_a = b.pat(INST_FM_BRASS, 88, 10, 3, 0, &[
            (A3, 4), (D4, 4), (C4, 4), (A3, 4),
            (A3, 4), (D4, 4), (F4, 6), (E4, 2),
            (D4, 4), (D4, 4), (AS3, 4), (A3, 4),
            (A3, 4), (G3, 4), (CS4, 8),
        ]);
        let t1_h_b = b.pat(INST_SYNTH_STRINGS, 92, 10, 4, 0, &[
            (A4, 8), (G4, 8), (A4, 8), (G4, 8),
            (F4, 8), (E4, 8), (F4, 8), (E4, 8),
        ]);
        let t1_h_c = b.pat(INST_ORGAN, 90, 11, 2, 0, &[
            (F4, 4), (E4, 4), (D4, 4), (C4, 4),
            (D4, 4), (AS3, 4), (CS4, 8),
            (F4, 4), (G4, 4), (A4, 4), (F4, 4),
            (E4, 4), (G4, 4), (CS4, 8),
        ]);

        // Harpsichord arpeggios
        let arp_dm = b.arp_bar(INST_HARPSICHORD, 80, 11, [D4, F4, A4, D5], 1);
        let arp_am = b.arp_bar(INST_HARPSICHORD, 80, 11, [A3, C4, E4, A4], 1);
        let arp_bb = b.arp_bar(INST_HARPSICHORD, 80, 11, [AS3, D4, F4, AS4], 1);
        let arp_a7 = b.arp_bar(INST_HARPSICHORD, 82, 11, [A3, CS4, E4, G4], 1);
        let arp_f  = b.arp_bar(INST_HARPSICHORD, 80, 11, [F3, A3, C4, F4], 0);
        let arp_c  = b.arp_bar(INST_HARPSICHORD, 80, 11, [C4, E4, G4, C5], 0);
        let arp_gm = b.arp_bar(INST_HARPSICHORD, 80, 11, [G3, AS3, D4, G4], 1);

        // Bass bars
        let bs_dm = b.bass_16th(INST_FM_FINGER_BASS, 114, D2, 2);
        let bs_c  = b.bass_16th(INST_FM_FINGER_BASS, 114, C2, 2);
        let bs_bb = b.bass_16th(INST_FM_FINGER_BASS, 114, AS2, 2);
        let bs_a  = b.bass_16th(INST_FM_FINGER_BASS, 114, A2, 2);
        let bs_f  = b.bass_16th(INST_FM_FINGER_BASS, 114, F2, 2);
        let bs_g  = b.bass_16th(INST_FM_FINGER_BASS, 114, G2, 2);

        // Choir pad (4-bar blocks)
        let pad_dm = b.pat(INST_CHOIR_PAD, 78, 5, 3, 0, &[
            (D4, 16), (C4, 16), (AS3, 16), (A3, 16),
        ]);
        let pad_f = b.pat(INST_CHOIR_PAD, 78, 5, 3, 0, &[
            (F4, 16), (E4, 16), (D4, 16), (C4, 16),
        ]);

        // Bell sparkle counter-voice (Ch5)
        let bell_1 = b.pat(INST_BELL, 76, 12, 0, 0, &[
            (D5, 4), (R, 4), (A5, 4), (R, 4),
            (F5, 4), (R, 4), (E5, 4), (R, 4),
            (D5, 4), (R, 4), (F5, 4), (R, 4),
            (E5, 4), (R, 4), (CS5, 4), (R, 4),
        ]);

        // 32 bars total: Intro(4) + A(8) + B(8) + C(8) + Bridge(4)
        b.push_song(SongBuilder {
            name: "Overture of the Lost Realm".into(),
            step_samples: bpm_to_step(124),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                // Ch0 Lead (8 entries of 4 bars = 32 bars; loop at entry 1 = bar 4)
                vec![o(t1_intro_lead), o(t1_a1), o(t1_a2), o(t1_b1), o(t1_b2), o(t1_c1), o(t1_c2), o(t1_br)],
                // Ch1 Harmony (8 entries of 4 bars = 32 bars)
                vec![o(r4), o(t1_h_a), o(t1_h_a), o(t1_h_b), o(t1_h_b), o(t1_h_c), o(t1_h_c), o(t1_h_a)],
                // Ch2 Harpsichord arps (32 x 1-bar entries)
                vec![
                    o(arp_dm), o(arp_bb), o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_am), o(arp_bb), o(arp_a7),
                    o(arp_dm), o(arp_f),  o(arp_gm), o(arp_a7),
                    o(arp_f),  o(arp_c),  o(arp_bb), o(arp_c),
                    o(arp_bb), o(arp_f),  o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_bb), o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_c),  o(arp_bb), o(arp_a7),
                    o(arp_bb), o(arp_gm), o(arp_dm), o(arp_a7),
                ],
                // Ch3 Bass (32 x 1-bar entries)
                vec![
                    o(bs_dm), o(bs_bb), o(bs_g),  o(bs_a),
                    o(bs_dm), o(bs_c),  o(bs_bb), o(bs_a),
                    o(bs_dm), o(bs_f),  o(bs_g),  o(bs_a),
                    o(bs_f),  o(bs_c),  o(bs_bb), o(bs_c),
                    o(bs_bb), o(bs_f),  o(bs_g),  o(bs_a),
                    o(bs_dm), o(bs_bb), o(bs_g),  o(bs_a),
                    o(bs_dm), o(bs_c),  o(bs_bb), o(bs_a),
                    o(bs_bb), o(bs_g),  o(bs_dm), o(bs_a),
                ],
                // Ch4 Choir Pad (8 x 4-bar entries)
                vec![o(pad_dm), o(pad_dm), o(pad_dm), o(pad_f), o(pad_f), o(pad_dm), o(pad_dm), o(pad_dm)],
                // Ch5 Bell accents (8 x 4-bar entries)
                vec![o(bell_1), o(r4), o(bell_1), o(r4), o(bell_1), o(r4), o(bell_1), o(r4)],
                // Ch6 Kick/Tom (32 x 1-bar entries)
                vec![
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                ],
                // Ch7 Snare/HH/Cymbal (32 x 1-bar entries)
                vec![
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 02: A Village Beyond Time (Frontier Village — G major / E minor)
    // 108 BPM, 28 bars (~62.2s), pastoral, wistful acoustic-FM RPG town theme
    // =========================================================================
    {
        let v_in = b.pat(INST_ELECTRIC_PIANO, 110, 7, 2, 0, &[
            (G4, 4), (B4, 4), (D5, 4), (B4, 4),
            (A4, 4), (FS4, 4), (G4, 8),
            (E4, 4), (G4, 4), (B4, 4), (A4, 4),
            (A4, 8), (D4, 8),
        ]);
        let v_a1 = b.pat(INST_FM_LEAD, 108, 6, 4, 2, &[
            (G4, 2), (A4, 2), (B4, 4), (D5, 3), (B4, 1), (C5, 2), (A4, 2),
            (B4, 4), (G4, 4), (FS4, 2), (G4, 2), (A4, 4),
            (G4, 2), (B4, 2), (D5, 2), (E5, 2), (D5, 3), (C5, 1), (B4, 2), (A4, 2),
            (B4, 4), (A4, 4), (G4, 8),
        ]);
        let v_a2 = b.pat(INST_FM_LEAD, 112, 6, 5, 2, &[
            (B4, 2), (D5, 2), (G5, 4), (FS5, 2), (E5, 2), (D5, 4),
            (C5, 2), (B4, 2), (A4, 2), (B4, 2), (A4, 8),
            (G4, 2), (B4, 2), (D5, 2), (C5, 2), (B4, 2), (A4, 2), (G4, 2), (FS4, 2),
            (E4, 4), (FS4, 4), (G4, 8),
        ]);
        // Section B: Wistful E minor / C major bridge
        let v_b1 = b.pat(INST_ELECTRIC_PIANO, 116, 7, 3, 0, &[
            (E4, 2), (G4, 2), (B4, 4), (A4, 2), (G4, 2), (FS4, 4),
            (G4, 2), (A4, 2), (B4, 4), (E5, 4), (D5, 4),
            (C5, 3), (B4, 1), (A4, 2), (G4, 2), (A4, 2), (B4, 2), (C5, 4),
            (B4, 4), (A4, 4), (FS4, 8),
        ]);
        let v_b2 = b.pat(INST_FM_LEAD, 112, 6, 5, 2, &[
            (E5, 3), (D5, 1), (B4, 4), (C5, 2), (B4, 2), (A4, 4),
            (G4, 2), (A4, 2), (B4, 4), (D5, 4), (B4, 4),
            (C5, 2), (D5, 2), (E5, 2), (C5, 2), (B4, 2), (A4, 2), (G4, 2), (A4, 2),
            (B4, 4), (A4, 4), (D5, 8),
        ]);
        // Section C: Gentle bell & strings variation
        let v_c1 = b.pat(INST_BELL, 102, 7, 0, 0, &[
            (G5, 4), (D5, 4), (E5, 4), (B4, 4),
            (C5, 4), (G4, 4), (A4, 4), (D5, 4),
            (B4, 4), (D5, 4), (C5, 4), (A4, 4),
            (G4, 4), (FS4, 4), (G4, 8),
        ]);
        let v_br = b.pat(INST_ELECTRIC_PIANO, 108, 7, 2, 0, &[
            (C5, 4), (B4, 4), (A4, 4), (G4, 4),
            (FS4, 4), (G4, 4), (A4, 4), (B4, 4),
            (C5, 4), (A4, 4), (B4, 4), (G4, 4),
            (A4, 8), (D4, 8),
        ]);

        // Counter-melody on Strings / Choir
        let v_h1 = b.pat(INST_SYNTH_STRINGS, 82, 10, 4, 0, &[
            (D4, 8), (E4, 8), (D4, 8), (C4, 8),
            (B3, 8), (C4, 8), (D4, 8), (B3, 8),
        ]);
        let v_h2 = b.pat(INST_CHOIR_PAD, 76, 11, 3, 0, &[
            (G4, 16), (FS4, 16), (E4, 16), (D4, 16),
        ]);

        let arp_g  = b.arp_bar(INST_ELECTRIC_PIANO, 74, 11, [G3, B3, D4, G4], 0);
        let arp_d  = b.arp_bar(INST_ELECTRIC_PIANO, 74, 11, [D3, FS3, A3, D4], 0);
        let arp_em = b.arp_bar(INST_ELECTRIC_PIANO, 74, 11, [E3, G3, B3, E4], 0);
        let arp_c  = b.arp_bar(INST_ELECTRIC_PIANO, 74, 11, [C3, E3, G3, C4], 0);
        let arp_am = b.arp_bar(INST_ELECTRIC_PIANO, 74, 11, [A3, C4, E4, A4], 0);

        let bs_g = b.bass_16th(INST_FM_FINGER_BASS, 108, G2, 3);
        let bs_d = b.bass_16th(INST_FM_FINGER_BASS, 108, D2, 3);
        let bs_e = b.bass_16th(INST_FM_FINGER_BASS, 108, E2, 3);
        let bs_c = b.bass_16th(INST_FM_FINGER_BASS, 108, C2, 3);
        let bs_a = b.bass_16th(INST_FM_FINGER_BASS, 108, A2, 3);

        // 28 bars = 7 x 4-bar blocks (Intro 4 + Loop 24)
        b.push_song(SongBuilder {
            name: "A Village Beyond Time".into(),
            step_samples: bpm_to_step(108),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(v_in), o(v_a1), o(v_a2), o(v_b1), o(v_b2), o(v_c1), o(v_br)],
                vec![o(r4), o(v_h1), o(v_h1), o(v_h2), o(v_h2), o(v_h1), o(v_h2)],
                vec![
                    o(arp_g), o(arp_d), o(arp_em), o(arp_d),
                    o(arp_g), o(arp_c), o(arp_g),  o(arp_d),
                    o(arp_g), o(arp_em),o(arp_c),  o(arp_d),
                    o(arp_em),o(arp_d), o(arp_c),  o(arp_d),
                    o(arp_em),o(arp_g), o(arp_am), o(arp_d),
                    o(arp_g), o(arp_em),o(arp_c),  o(arp_d),
                    o(arp_c), o(arp_d), o(arp_em), o(arp_d),
                ],
                vec![
                    o(bs_g), o(bs_d), o(bs_e), o(bs_d),
                    o(bs_g), o(bs_c), o(bs_g), o(bs_d),
                    o(bs_g), o(bs_e), o(bs_c), o(bs_d),
                    o(bs_e), o(bs_d), o(bs_c), o(bs_d),
                    o(bs_e), o(bs_g), o(bs_a), o(bs_d),
                    o(bs_g), o(bs_e), o(bs_c), o(bs_d),
                    o(bs_c), o(bs_d), o(bs_e), o(bs_d),
                ],
                vec![o(r4), o(v_h2), o(v_h2), o(v_h1), o(v_h1), o(v_h2), o(v_h2)],
                vec![o(r4), o(r4), o(v_c1), o(r4), o(r4), o(r4), o(r4)],
                vec![
                    o(r1), o(r1), o(r1), o(dk_soft),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_soft),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_soft),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_soft),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                ],
                vec![
                    o(r1), o(r1), o(r1), o(dh_soft),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_soft),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_soft),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_soft),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_soft),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_soft),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 03: Through the Whispering Woods (Woods — E Dorian/Minor Falcom Rock!)
    // 150 BPM, 36 bars (~57.6s), driving 16th FM Slap Bass, blazing FM Lead + Brass!
    // =========================================================================
    {
        let w_in = b.pat(INST_FM_BRASS, 118, 6, 3, 0, &[
            (E4, 2), (R, 1), (G4, 1), (B4, 4), (A4, 2), (G4, 2), (FS4, 4),
            (E4, 2), (R, 1), (G4, 1), (B4, 2), (D5, 2), (E5, 6), (D5, 2),
            (C5, 2), (B4, 2), (A4, 2), (G4, 2), (FS4, 2), (G4, 2), (A4, 4),
            (B4, 4), (FS4, 4), (B4, 6), (R, 2),
        ]);
        let w_a1 = b.pat(INST_FM_LEAD, 124, 6, 5, 1, &[
            (E4, 2), (G4, 1), (A4, 1), (B4, 3), (A4, 1), (G4, 2), (FS4, 2), (E4, 2), (D4, 2),
            (E4, 2), (G4, 1), (A4, 1), (B4, 2), (D5, 2), (E5, 4), (D5, 4),
            (C5, 3), (B4, 1), (A4, 2), (G4, 2), (FS4, 2), (G4, 2), (A4, 2), (B4, 2),
            (G4, 3), (FS4, 1), (E4, 4), (B3, 4), (D4, 4),
        ]);
        let w_a2 = b.pat(INST_FM_LEAD, 126, 6, 6, 1, &[
            (E5, 2), (D5, 1), (B4, 1), (A4, 2), (G4, 2), (A4, 2), (B4, 2), (D5, 4),
            (E5, 2), (FS5, 2), (G5, 4), (FS5, 2), (E5, 2), (D5, 4),
            (C5, 2), (E5, 2), (D5, 2), (B4, 2), (A4, 2), (G4, 2), (FS4, 2), (A4, 2),
            (B4, 4), (FS4, 4), (E4, 8),
        ]);
        // Section B: Soaring G Major / C Major chorus
        let w_b1 = b.pat(INST_FM_BRASS, 122, 7, 4, 0, &[
            (G4, 2), (B4, 2), (D5, 4), (C5, 2), (B4, 2), (A4, 4),
            (B4, 2), (D5, 2), (G5, 4), (FS5, 2), (E5, 2), (D5, 4),
            (E5, 3), (D5, 1), (C5, 2), (B4, 2), (A4, 2), (G4, 2), (A4, 4),
            (B4, 6), (A4, 2), (B4, 8),
        ]);
        let w_b2 = b.pat(INST_FM_LEAD, 126, 6, 5, 1, &[
            (C5, 2), (D5, 2), (E5, 4), (D5, 2), (C5, 2), (B4, 4),
            (A4, 2), (B4, 2), (C5, 2), (E5, 2), (D5, 6), (B4, 2),
            (A4, 2), (G4, 2), (FS4, 2), (A4, 2), (B4, 2), (D5, 2), (FS5, 4),
            (E5, 4), (DS5, 4), (B4, 8),
        ]);
        // Section C: Syncopated FM Guitar + PSG fusion solo!
        let w_c1 = b.pat(INST_FM_GUITAR, 122, 5, 6, 2, &[
            (E5, 1), (D5, 1), (B4, 1), (G4, 1), (A4, 2), (B4, 2), (D5, 1), (B4, 1), (A4, 1), (G4, 1), (FS4, 4),
            (G4, 1), (A4, 1), (B4, 1), (D5, 1), (E5, 2), (G5, 2), (FS5, 3), (E5, 1), (D5, 4),
            (C5, 1), (B4, 1), (A4, 1), (G4, 1), (A4, 2), (C5, 2), (B4, 2), (A4, 2), (G4, 2), (FS4, 2),
            (E4, 2), (G4, 2), (B4, 2), (DS5, 2), (E5, 8),
        ]);
        let w_c2 = b.pat(INST_FM_LEAD, 124, 6, 5, 1, &[
            (G5, 2), (FS5, 2), (E5, 2), (D5, 2), (E5, 2), (B4, 2), (D5, 4),
            (C5, 2), (B4, 2), (A4, 2), (G4, 2), (A4, 4), (FS4, 4),
            (G4, 2), (A4, 2), (B4, 2), (C5, 2), (D5, 2), (E5, 2), (FS5, 4),
            (G5, 4), (FS5, 4), (E5, 8),
        ]);
        // Section D: Dramatic modulation to F# minor -> B7 turnaround!
        let w_d1 = b.pat(INST_FM_BRASS, 122, 7, 4, 0, &[
            (FS4, 2), (A4, 2), (CS5, 4), (B4, 2), (A4, 2), (GS4, 4),
            (A4, 2), (CS5, 2), (FS5, 4), (E5, 2), (D5, 2), (CS5, 4),
            (D5, 2), (CS5, 2), (B4, 2), (A4, 2), (G4, 2), (FS4, 2), (E4, 4),
            (FS4, 4), (B4, 4), (DS5, 8),
        ]);

        // Counter-melody
        let w_ha = b.pat(INST_FM_BRASS, 88, 10, 3, 0, &[
            (B3, 4), (E4, 4), (D4, 4), (B3, 4),
            (C4, 4), (E4, 4), (G4, 4), (FS4, 4),
            (E4, 4), (C4, 4), (D4, 4), (A3, 4),
            (B3, 4), (DS4, 4), (B3, 8),
        ]);
        let w_hb = b.pat(INST_SYNTH_STRINGS, 86, 10, 4, 0, &[
            (B4, 8), (A4, 8), (B4, 8), (A4, 8),
            (G4, 8), (FS4, 8), (G4, 8), (FS4, 8),
        ]);

        // PSG rapid 16th arpeggios
        let arp_em = b.arp_bar(INST_PSG_LEAD, 68, 11, [E4, G4, B4, E5], 0);
        let arp_d  = b.arp_bar(INST_PSG_LEAD, 68, 11, [D4, FS4, A4, D5], 0);
        let arp_c  = b.arp_bar(INST_PSG_LEAD, 68, 11, [C4, E4, G4, C5], 0);
        let arp_b7 = b.arp_bar(INST_PSG_LEAD, 70, 11, [B3, DS4, FS4, A4], 1);
        let arp_g  = b.arp_bar(INST_PSG_LEAD, 68, 11, [G3, B3, D4, G4], 0);
        let arp_fm = b.arp_bar(INST_PSG_LEAD, 70, 11, [FS4, A4, CS5, FS5], 1);

        // Blistering 16th FM Slap Bass!
        let bs_e  = b.bass_16th(INST_FM_SLAP_BASS, 120, E2, 0);
        let bs_d  = b.bass_16th(INST_FM_SLAP_BASS, 120, D2, 0);
        let bs_c  = b.bass_16th(INST_FM_SLAP_BASS, 120, C2, 0);
        let bs_b  = b.bass_16th(INST_FM_SLAP_BASS, 120, B2, 0);
        let bs_g  = b.bass_16th(INST_FM_SLAP_BASS, 120, G2, 0);
        let bs_a  = b.bass_16th(INST_FM_SLAP_BASS, 120, A2, 0);
        let bs_fs = b.bass_16th(INST_FM_SLAP_BASS, 120, FS2, 0);

        let org_em = b.pat(INST_ORGAN, 72, 5, 2, 0, &[
            (E4, 8), (R, 8), (D4, 8), (R, 8), (C4, 8), (R, 8), (B3, 8), (R, 8),
        ]);

        // 36 bars = 9 x 4-bar blocks (Intro 4 + Loop 32)
        b.push_song(SongBuilder {
            name: "Through the Whispering Woods".into(),
            step_samples: bpm_to_step(150),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(w_in), o(w_a1), o(w_a2), o(w_b1), o(w_b2), o(w_c1), o(w_c2), o(w_d1), o(w_a2)],
                vec![o(r4),   o(w_ha), o(w_ha), o(w_hb), o(w_hb), o(w_ha), o(w_hb), o(w_ha), o(w_ha)],
                vec![
                    o(arp_em), o(arp_d),  o(arp_c),  o(arp_b7),
                    o(arp_em), o(arp_d),  o(arp_c),  o(arp_b7),
                    o(arp_em), o(arp_g),  o(arp_c),  o(arp_b7),
                    o(arp_g),  o(arp_d),  o(arp_c),  o(arp_d),
                    o(arp_c),  o(arp_g),  o(arp_d),  o(arp_b7),
                    o(arp_em), o(arp_d),  o(arp_c),  o(arp_b7),
                    o(arp_em), o(arp_c),  o(arp_d),  o(arp_em),
                    o(arp_fm), o(arp_d),  o(arp_em), o(arp_b7),
                    o(arp_em), o(arp_d),  o(arp_c),  o(arp_b7),
                ],
                vec![
                    o(bs_e),  o(bs_d), o(bs_c), o(bs_b),
                    o(bs_e),  o(bs_d), o(bs_c), o(bs_b),
                    o(bs_e),  o(bs_g), o(bs_c), o(bs_b),
                    o(bs_g),  o(bs_d), o(bs_c), o(bs_d),
                    o(bs_c),  o(bs_a), o(bs_d), o(bs_b),
                    o(bs_e),  o(bs_d), o(bs_c), o(bs_b),
                    o(bs_e),  o(bs_c), o(bs_d), o(bs_e),
                    o(bs_fs), o(bs_d), o(bs_e), o(bs_b),
                    o(bs_e),  o(bs_d), o(bs_c), o(bs_b),
                ],
                vec![o(r4), o(org_em), o(org_em), o(w_hb), o(w_hb), o(org_em), o(org_em), o(org_em), o(org_em)],
                vec![o(r4), o(r4), o(r4), o(r4), o(r4), o(w_ha), o(w_ha), o(r4), o(r4)],
                vec![
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                ],
                vec![
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 04: Echoes Beneath the Earth (Aqueduct — A minor -> C# minor fusion)
    // 132 BPM, 32 bars (~58.2s), crystalline bells, EP arps, syncopated slap bass
    // =========================================================================
    {
        let q_in = b.pat(INST_BELL, 108, 7, 0, 0, &[
            (A4, 4), (E5, 4), (D5, 4), (C5, 4),
            (B4, 4), (G4, 4), (A4, 8),
            (F4, 4), (C5, 4), (B4, 4), (G4, 4),
            (E4, 8), (GS4, 8),
        ]);
        let q_a1 = b.pat(INST_FM_LEAD, 118, 6, 5, 2, &[
            (A4, 3), (E5, 1), (D5, 2), (C5, 2), (B4, 4), (G4, 4),
            (A4, 2), (B4, 2), (C5, 2), (D5, 2), (E5, 6), (R, 2),
            (F5, 2), (E5, 2), (D5, 2), (C5, 2), (B4, 2), (C5, 2), (D5, 4),
            (C5, 2), (B4, 2), (GS4, 2), (B4, 2), (A4, 6), (R, 2),
        ]);
        let q_a2 = b.pat(INST_ELECTRIC_PIANO, 120, 6, 3, 0, &[
            (C5, 3), (B4, 1), (A4, 2), (E4, 2), (G4, 2), (A4, 2), (B4, 4),
            (A4, 2), (C5, 2), (E5, 2), (G5, 2), (FS5, 4), (E5, 4),
            (F5, 3), (D5, 1), (C5, 2), (A4, 2), (B4, 2), (G4, 2), (E4, 4),
            (GS4, 2), (B4, 2), (E5, 4), (A4, 8),
        ]);
        // Section B: Shimmering F Major / D minor subterranean reflection
        let q_b1 = b.pat(INST_FM_LEAD, 120, 6, 5, 2, &[
            (F4, 2), (A4, 2), (C5, 4), (B4, 2), (A4, 2), (G4, 4),
            (E4, 2), (G4, 2), (B4, 4), (A4, 2), (G4, 2), (E4, 4),
            (D4, 2), (F4, 2), (A4, 4), (G4, 2), (F4, 2), (E4, 4),
            (E4, 4), (GS4, 4), (B4, 8),
        ]);
        // Section C: Dramatic C# minor / E major modulation (The Scheme / Ys fusion!)
        let q_c1 = b.pat(INST_FM_LEAD, 122, 6, 6, 2, &[
            (CS5, 3), (GS5, 1), (FS5, 2), (E5, 2), (DS5, 4), (B4, 4),
            (CS5, 2), (DS5, 2), (E5, 2), (FS5, 2), (GS5, 6), (E5, 2),
            (A5, 2), (GS5, 2), (FS5, 2), (E5, 2), (DS5, 2), (E5, 2), (FS5, 4),
            (E5, 2), (DS5, 2), (C5, 2), (DS5, 2), (CS5, 8),
        ]);
        let q_c2 = b.pat(INST_BELL, 108, 7, 0, 0, &[
            (E5, 2), (D5, 2), (C5, 2), (B4, 2), (A4, 4), (E4, 4),
            (F4, 2), (G4, 2), (A4, 2), (C5, 2), (B4, 4), (G4, 4),
            (A4, 2), (C5, 2), (E5, 2), (D5, 2), (C5, 2), (B4, 2), (A4, 4),
            (GS4, 4), (E4, 4), (A4, 8),
        ]);
        let q_br = b.pat(INST_FM_BRASS, 112, 7, 4, 0, &[
            (D5, 4), (C5, 4), (B4, 4), (A4, 4),
            (G4, 4), (A4, 4), (B4, 4), (E5, 4),
            (F5, 4), (E5, 4), (D5, 4), (C5, 4),
            (B4, 4), (GS4, 4), (E4, 8),
        ]);

        let q_pad_am = b.pat(INST_CHOIR_PAD, 80, 5, 3, 0, &[
            (A4, 16), (G4, 16), (F4, 16), (E4, 16),
        ]);
        let q_pad_cs = b.pat(INST_CHOIR_PAD, 80, 5, 3, 0, &[
            (CS5, 16), (B4, 16), (A4, 16), (GS4, 16),
        ]);
        let q_str = b.pat(INST_SYNTH_STRINGS, 82, 10, 4, 0, &[
            (E4, 8), (C4, 8), (D4, 8), (B3, 8),
            (C4, 8), (A3, 8), (B3, 8), (GS3, 8),
        ]);

        let arp_am  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [A3, C4, E4, A4], 0);
        let arp_g   = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [G3, B3, D4, G4], 0);
        let arp_f   = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [F3, A3, C4, F4], 0);
        let arp_e7  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [E3, GS3, B3, E4], 0);
        let arp_dm  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [D3, F3, A3, D4], 0);
        let arp_csm = b.arp_bar(INST_ELECTRIC_PIANO, 80, 11, [CS4, E4, GS4, CS5], 0);
        let arp_b   = b.arp_bar(INST_ELECTRIC_PIANO, 80, 11, [B3, DS4, FS4, B4], 0);

        let bs_a  = b.bass_16th(INST_FM_SLAP_BASS, 116, A2, 1);
        let bs_g  = b.bass_16th(INST_FM_SLAP_BASS, 116, G2, 1);
        let bs_f  = b.bass_16th(INST_FM_SLAP_BASS, 116, F2, 1);
        let bs_e  = b.bass_16th(INST_FM_SLAP_BASS, 116, E2, 1);
        let bs_d  = b.bass_16th(INST_FM_SLAP_BASS, 116, D2, 1);
        let bs_cs = b.bass_16th(INST_FM_SLAP_BASS, 116, CS2, 1);
        let bs_b  = b.bass_16th(INST_FM_SLAP_BASS, 116, B2, 1);

        // 32 bars = 8 x 4-bar blocks (Intro 4 + Loop 28)
        b.push_song(SongBuilder {
            name: "Echoes Beneath the Earth".into(),
            step_samples: bpm_to_step(132),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(q_in), o(q_a1), o(q_a2), o(q_b1), o(q_c1), o(q_c2), o(q_a1), o(q_br)],
                vec![o(r4),   o(q_str),o(q_str),o(q_str),o(q_pad_cs), o(q_str), o(q_str), o(q_str)],
                vec![
                    o(arp_am), o(arp_g),  o(arp_f),  o(arp_e7),
                    o(arp_am), o(arp_g),  o(arp_f),  o(arp_e7),
                    o(arp_am), o(arp_dm), o(arp_g),  o(arp_e7),
                    o(arp_f),  o(arp_e7), o(arp_dm), o(arp_e7),
                    o(arp_csm),o(arp_b),  o(arp_am), o(arp_e7),
                    o(arp_am), o(arp_f),  o(arp_dm), o(arp_e7),
                    o(arp_am), o(arp_g),  o(arp_f),  o(arp_e7),
                    o(arp_dm), o(arp_g),  o(arp_f),  o(arp_e7),
                ],
                vec![
                    o(bs_a),  o(bs_g), o(bs_f), o(bs_e),
                    o(bs_a),  o(bs_g), o(bs_f), o(bs_e),
                    o(bs_a),  o(bs_d), o(bs_g), o(bs_e),
                    o(bs_f),  o(bs_e), o(bs_d), o(bs_e),
                    o(bs_cs), o(bs_b), o(bs_a), o(bs_e),
                    o(bs_a),  o(bs_f), o(bs_d), o(bs_e),
                    o(bs_a),  o(bs_g), o(bs_f), o(bs_e),
                    o(bs_d),  o(bs_g), o(bs_f), o(bs_e),
                ],
                vec![o(q_pad_am), o(q_pad_am), o(q_pad_am), o(q_pad_am), o(q_pad_cs), o(q_pad_am), o(q_pad_am), o(q_pad_am)],
                vec![o(r4), o(r4), o(q_in), o(r4), o(r4), o(r4), o(q_in), o(r4)],
                vec![
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_sync), o(dk_sync), o(dk_sync), o(dk_fill),
                    o(dk_sync), o(dk_sync), o(dk_sync), o(dk_fill),
                    o(dk_sync), o(dk_sync), o(dk_sync), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_sync), o(dk_sync), o(dk_sync), o(dk_fill),
                    o(dk_sync), o(dk_sync), o(dk_sync), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                ],
                vec![
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 05: Sanctuary of the Ancients (Sanctuary — C minor Gothic Prog Rock)
    // 142 BPM, 36 bars (~60.8s), Harpsichord + Organ + FM Guitar + Brass + Slap Bass
    // =========================================================================
    {
        let s_in = b.pat(INST_ORGAN, 118, 6, 2, 0, &[
            (C4, 4), (DS4, 4), (G4, 4), (FS4, 4),
            (G4, 6), (F4, 2), (DS4, 4), (D4, 4),
            (C4, 4), (G4, 4), (GS4, 4), (G4, 4),
            (F4, 4), (DS4, 4), (D4, 4), (G4, 4),
        ]);
        let s_a1 = b.pat(INST_FM_LEAD, 124, 6, 5, 1, &[
            (C4, 1), (DS4, 1), (G4, 2), (C5, 2), (B4, 1), (C5, 1), (D5, 2), (G4, 2), (F4, 2), (DS4, 2),
            (D4, 2), (F4, 2), (GS4, 2), (G4, 2), (F4, 1), (DS4, 1), (D4, 2), (G4, 4),
            (C5, 2), (AS4, 1), (GS4, 1), (G4, 2), (F4, 2), (DS4, 2), (F4, 2), (G4, 4),
            (GS4, 2), (G4, 2), (F4, 2), (D4, 2), (C4, 6), (G4, 2),
        ]);
        let s_a2 = b.pat(INST_FM_GUITAR, 122, 5, 5, 0, &[
            (C5, 2), (G4, 1), (DS4, 1), (G4, 2), (C5, 2), (D5, 2), (DS5, 2), (F5, 4),
            (DS5, 2), (D5, 2), (C5, 2), (B4, 2), (C5, 4), (G4, 4),
            (GS4, 2), (C5, 2), (DS5, 2), (D5, 2), (C5, 2), (AS4, 2), (GS4, 2), (G4, 2),
            (F4, 2), (G4, 2), (GS4, 2), (B4, 2), (C5, 8),
        ]);
        // Section B: Ab Major majestic cathedral chorus
        let s_b1 = b.pat(INST_FM_BRASS, 122, 7, 4, 0, &[
            (GS4, 3), (C5, 1), (DS5, 4), (D5, 2), (C5, 2), (AS4, 4),
            (C5, 2), (DS5, 2), (G5, 4), (F5, 2), (DS5, 2), (D5, 4),
            (DS5, 3), (D5, 1), (C5, 2), (AS4, 2), (GS4, 2), (G4, 2), (F4, 4),
            (G4, 6), (B4, 2), (D5, 8),
        ]);
        // Section C: Dramatic prog-rock tritone modulation to F# minor -> G7!
        let s_c1 = b.pat(INST_ORGAN, 120, 6, 3, 0, &[
            (FS4, 2), (A4, 2), (CS5, 2), (FS5, 2), (E5, 2), (D5, 2), (CS5, 4),
            (B4, 2), (CS5, 2), (D5, 2), (FS5, 2), (E5, 4), (CS5, 4),
            (D5, 2), (C5, 2), (B4, 2), (A4, 2), (G4, 2), (F4, 2), (DS4, 2), (D4, 2),
            (G4, 4), (B4, 4), (D5, 4), (F5, 4),
        ]);
        let s_c2 = b.pat(INST_FM_GUITAR, 124, 5, 6, 2, &[
            (G5, 1), (F5, 1), (DS5, 1), (D5, 1), (C5, 2), (G4, 2), (GS4, 2), (B4, 2), (D5, 4),
            (DS5, 1), (D5, 1), (C5, 1), (B4, 1), (C5, 2), (DS5, 2), (F5, 4), (D5, 4),
            (DS5, 2), (D5, 2), (C5, 2), (AS4, 2), (GS4, 2), (G4, 2), (F4, 2), (DS4, 2),
            (D4, 2), (G4, 2), (B4, 2), (D5, 2), (C5, 8),
        ]);

        let s_h1 = b.pat(INST_FM_BRASS, 88, 10, 3, 0, &[
            (G3, 4), (C4, 4), (B3, 4), (G3, 4),
            (GS3, 4), (F3, 4), (G3, 4), (B3, 4),
            (C4, 4), (DS4, 4), (F4, 4), (D4, 4),
            (GS3, 4), (G3, 4), (C4, 8),
        ]);
        let s_pad = b.pat(INST_CHOIR_PAD, 80, 5, 3, 0, &[
            (C4, 16), (GS3, 16), (F4, 16), (G4, 16),
        ]);

        let arp_cm  = b.arp_bar(INST_HARPSICHORD, 84, 11, [C4, DS4, G4, C5], 1);
        let arp_ab  = b.arp_bar(INST_HARPSICHORD, 84, 11, [GS3, C4, DS4, GS4], 1);
        let arp_fm  = b.arp_bar(INST_HARPSICHORD, 84, 11, [F3, GS3, C4, F4], 1);
        let arp_g7  = b.arp_bar(INST_HARPSICHORD, 86, 11, [G3, B3, D4, F4], 1);
        let arp_bb  = b.arp_bar(INST_HARPSICHORD, 84, 11, [AS3, D4, F4, AS4], 1);
        let arp_fsm = b.arp_bar(INST_HARPSICHORD, 86, 11, [FS3, A3, CS4, FS4], 1);

        let bs_c  = b.bass_16th(INST_FM_SLAP_BASS, 118, C2, 2);
        let bs_ab = b.bass_16th(INST_FM_SLAP_BASS, 118, GS2, 2);
        let bs_f  = b.bass_16th(INST_FM_SLAP_BASS, 118, F2, 2);
        let bs_g  = b.bass_16th(INST_FM_SLAP_BASS, 118, G2, 2);
        let bs_bb = b.bass_16th(INST_FM_SLAP_BASS, 118, AS2, 2);
        let bs_fs = b.bass_16th(INST_FM_SLAP_BASS, 118, FS2, 2);

        // 36 bars = 9 x 4-bar blocks (Intro 4 + Loop 32)
        b.push_song(SongBuilder {
            name: "Sanctuary of the Ancients".into(),
            step_samples: bpm_to_step(142),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(s_in), o(s_a1), o(s_a2), o(s_b1), o(s_a1), o(s_c1), o(s_c2), o(s_b1), o(s_a2)],
                vec![o(r4),   o(s_h1), o(s_h1), o(s_h1), o(s_h1), o(s_h1), o(s_h1), o(s_h1), o(s_h1)],
                vec![
                    o(arp_cm), o(arp_ab), o(arp_fm), o(arp_g7),
                    o(arp_cm), o(arp_fm), o(arp_ab), o(arp_g7),
                    o(arp_cm), o(arp_bb), o(arp_ab), o(arp_g7),
                    o(arp_ab), o(arp_bb), o(arp_cm), o(arp_g7),
                    o(arp_cm), o(arp_fm), o(arp_ab), o(arp_g7),
                    o(arp_fsm),o(arp_fsm),o(arp_fm), o(arp_g7),
                    o(arp_cm), o(arp_fm), o(arp_ab), o(arp_g7),
                    o(arp_ab), o(arp_bb), o(arp_cm), o(arp_g7),
                    o(arp_cm), o(arp_fm), o(arp_ab), o(arp_g7),
                ],
                vec![
                    o(bs_c),  o(bs_ab), o(bs_f),  o(bs_g),
                    o(bs_c),  o(bs_f),  o(bs_ab), o(bs_g),
                    o(bs_c),  o(bs_bb), o(bs_ab), o(bs_g),
                    o(bs_ab), o(bs_bb), o(bs_c),  o(bs_g),
                    o(bs_c),  o(bs_f),  o(bs_ab), o(bs_g),
                    o(bs_fs), o(bs_fs), o(bs_f),  o(bs_g),
                    o(bs_c),  o(bs_f),  o(bs_ab), o(bs_g),
                    o(bs_ab), o(bs_bb), o(bs_c),  o(bs_g),
                    o(bs_c),  o(bs_f),  o(bs_ab), o(bs_g),
                ],
                vec![o(s_pad), o(s_pad), o(s_pad), o(s_pad), o(s_pad), o(s_pad), o(s_pad), o(s_pad), o(s_pad)],
                vec![o(r4), o(r4), o(r4), o(s_in), o(r4), o(r4), o(s_h1), o(r4), o(r4)],
                vec![
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                ],
                vec![
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 06: Trial of the Guardian (Mini-Boss — F# minor blistering FM Metal)
    // 164 BPM, 36 bars (~52.7s), urgent high-speed duel!
    // =========================================================================
    {
        let m_in = b.pat(INST_FM_GUITAR, 124, 5, 4, 0, &[
            (FS4, 1), (FS4, 1), (A4, 2), (GS4, 1), (A4, 1), (B4, 2), (CS5, 2), (B4, 1), (A4, 1), (GS4, 2), (F4, 2),
            (FS4, 1), (FS4, 1), (CS5, 2), (B4, 2), (A4, 2), (GS4, 2), (A4, 2), (B4, 4),
            (D5, 2), (CS5, 2), (B4, 2), (A4, 2), (GS4, 2), (A4, 2), (B4, 4),
            (CS5, 4), (F4, 4), (CS5, 6), (R, 2),
        ]);
        let m_a1 = b.pat(INST_FM_LEAD, 126, 6, 6, 1, &[
            (FS4, 1), (A4, 1), (CS5, 2), (FS5, 2), (E5, 1), (D5, 1), (CS5, 2), (B4, 2), (A4, 2), (GS4, 2),
            (A4, 2), (CS5, 2), (E5, 2), (D5, 2), (CS5, 4), (B4, 4),
            (D5, 2), (CS5, 1), (B4, 1), (A4, 2), (GS4, 2), (FS4, 2), (A4, 2), (CS5, 4),
            (B4, 2), (A4, 2), (GS4, 2), (F4, 2), (FS4, 6), (CS5, 2),
        ]);
        let m_a2 = b.pat(INST_FM_GUITAR, 124, 5, 6, 1, &[
            (FS5, 2), (E5, 1), (D5, 1), (CS5, 2), (B4, 2), (CS5, 2), (E5, 2), (FS5, 4),
            (GS5, 2), (FS5, 2), (E5, 2), (D5, 2), (CS5, 4), (A4, 4),
            (B4, 2), (D5, 2), (FS5, 2), (E5, 2), (D5, 2), (CS5, 2), (B4, 2), (A4, 2),
            (GS4, 2), (B4, 2), (CS5, 2), (F5, 2), (FS5, 8),
        ]);
        let m_b1 = b.pat(INST_FM_BRASS, 124, 7, 4, 0, &[
            (A4, 2), (CS5, 2), (E5, 4), (D5, 2), (CS5, 2), (B4, 4),
            (CS5, 2), (E5, 2), (A5, 4), (GS5, 2), (FS5, 2), (E5, 4),
            (D5, 3), (CS5, 1), (B4, 2), (A4, 2), (GS4, 2), (A4, 2), (B4, 4),
            (CS5, 4), (E5, 4), (CS5, 8),
        ]);
        let m_c1 = b.pat(INST_FM_LEAD, 126, 6, 6, 2, &[
            (D5, 1), (E5, 1), (F5, 2), (A5, 2), (G5, 2), (F5, 2), (E5, 2), (D5, 4),
            (CS5, 1), (D5, 1), (E5, 2), (G5, 2), (F5, 2), (E5, 4), (CS5, 4),
            (D5, 2), (CS5, 2), (B4, 2), (A4, 2), (GS4, 2), (B4, 2), (D5, 4),
            (CS5, 2), (F4, 2), (GS4, 2), (CS5, 2), (F5, 8),
        ]);

        let m_h = b.pat(INST_FM_BRASS, 90, 10, 3, 0, &[
            (CS4, 4), (FS4, 4), (E4, 4), (D4, 4),
            (CS4, 4), (A3, 4), (B3, 4), (CS4, 4),
            (D4, 4), (FS4, 4), (E4, 4), (CS4, 4),
            (B3, 4), (GS3, 4), (CS4, 8),
        ]);

        let arp_fs = b.arp_bar(INST_PSG_LEAD, 74, 11, [FS4, A4, CS5, FS5], 1);
        let arp_e  = b.arp_bar(INST_PSG_LEAD, 74, 11, [E4, GS4, B4, E5], 1);
        let arp_d  = b.arp_bar(INST_PSG_LEAD, 74, 11, [D4, FS4, A4, D5], 1);
        let arp_cs = b.arp_bar(INST_PSG_LEAD, 76, 11, [CS4, F4, GS4, B4], 1);
        let arp_a  = b.arp_bar(INST_PSG_LEAD, 74, 11, [A3, CS4, E4, A4], 0);
        let arp_dm = b.arp_bar(INST_PSG_LEAD, 76, 11, [D4, F4, A4, D5], 1);

        let bs_fs = b.bass_16th(INST_FM_SLAP_BASS, 122, FS2, 0);
        let bs_e  = b.bass_16th(INST_FM_SLAP_BASS, 122, E2, 0);
        let bs_d  = b.bass_16th(INST_FM_SLAP_BASS, 122, D2, 0);
        let bs_cs = b.bass_16th(INST_FM_SLAP_BASS, 122, CS2, 0);
        let bs_a  = b.bass_16th(INST_FM_SLAP_BASS, 122, A2, 0);

        let org_fs = b.pat(INST_ORGAN, 78, 5, 2, 0, &[
            (FS4, 16), (E4, 16), (D4, 16), (CS4, 16),
        ]);

        b.push_song(SongBuilder {
            name: "Trial of the Guardian".into(),
            step_samples: bpm_to_step(164),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(m_in), o(m_a1), o(m_a2), o(m_b1), o(m_a1), o(m_c1), o(m_a2), o(m_b1), o(m_in)],
                vec![o(r4),   o(m_h),  o(m_h),  o(m_h),  o(m_h),  o(m_h),  o(m_h),  o(m_h),  o(m_h)],
                vec![
                    o(arp_fs), o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_fs), o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_fs), o(arp_a),  o(arp_d),  o(arp_cs),
                    o(arp_a),  o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_fs), o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_dm), o(arp_cs), o(arp_d),  o(arp_cs),
                    o(arp_fs), o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_a),  o(arp_e),  o(arp_d),  o(arp_cs),
                    o(arp_fs), o(arp_e),  o(arp_d),  o(arp_cs),
                ],
                vec![
                    o(bs_fs), o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_fs), o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_fs), o(bs_a),  o(bs_d), o(bs_cs),
                    o(bs_a),  o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_fs), o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_d),  o(bs_cs), o(bs_d), o(bs_cs),
                    o(bs_fs), o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_a),  o(bs_e),  o(bs_d), o(bs_cs),
                    o(bs_fs), o(bs_e),  o(bs_d), o(bs_cs),
                ],
                vec![o(org_fs), o(org_fs), o(org_fs), o(org_fs), o(org_fs), o(org_fs), o(org_fs), o(org_fs), o(org_fs)],
                vec![o(r4), o(r4), o(m_h), o(r4), o(r4), o(m_h), o(r4), o(m_h), o(r4)],
                vec![
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                ],
                vec![
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 07: The Last Seal (Final Boss — D minor dramatic FM Rock Climax!)
    // 158 BPM, 40 bars (~60.8s) — Heroic battle transformation of the MAIN LEITMOTIF!
    // =========================================================================
    {
        let f_in = b.pat(INST_FM_GUITAR, 126, 5, 5, 0, &[
            (D4, 2), (D4, 1), (E4, 1), (F4, 2), (A4, 2), (G4, 2), (F4, 2), (E4, 2), (CS4, 2),
            (D4, 2), (F4, 1), (G4, 1), (A4, 2), (D5, 2), (CS5, 4), (A4, 4),
            (AS4, 2), (A4, 2), (G4, 2), (F4, 2), (E4, 2), (G4, 2), (A4, 2), (CS5, 2),
            (D5, 4), (A4, 4), (E5, 8),
        ]);
        // Section A: Blazing FM Lead heroic riff
        let f_a1 = b.pat(INST_FM_LEAD, 126, 6, 6, 1, &[
            (D5, 2), (C5, 1), (AS4, 1), (A4, 2), (G4, 2), (F4, 2), (G4, 2), (A4, 2), (D5, 2),
            (C5, 2), (AS4, 1), (A4, 1), (G4, 2), (F4, 2), (E4, 4), (A4, 4),
            (AS4, 2), (D5, 2), (F5, 2), (E5, 2), (D5, 2), (C5, 2), (AS4, 2), (A4, 2),
            (G4, 2), (A4, 2), (CS5, 2), (E5, 2), (D5, 6), (A4, 2),
        ]);
        let f_a2 = b.pat(INST_FM_GUITAR, 126, 5, 6, 1, &[
            (F5, 2), (E5, 1), (D5, 1), (CS5, 2), (A4, 2), (D5, 2), (E5, 2), (F5, 4),
            (G5, 2), (F5, 2), (E5, 2), (D5, 2), (CS5, 4), (A4, 4),
            (AS4, 2), (C5, 2), (D5, 2), (E5, 2), (F5, 2), (E5, 2), (D5, 2), (C5, 2),
            (AS4, 2), (A4, 2), (G4, 2), (E4, 2), (A4, 8),
        ]);
        // Section B: Dramatic Neapolitan Eb Major -> G minor modulation!
        let f_b1 = b.pat(INST_FM_BRASS, 124, 7, 4, 0, &[
            (DS5, 3), (D5, 1), (C5, 2), (AS4, 2), (G4, 4), (AS4, 4),
            (DS5, 2), (F5, 2), (G5, 4), (F5, 2), (DS5, 2), (D5, 4),
            (C5, 3), (AS4, 1), (A4, 2), (G4, 2), (F4, 2), (G4, 2), (A4, 4),
            (AS4, 4), (G4, 4), (A4, 8),
        ]);
        // Section C: MAIN LEITMOTIF BATTLE CLIMAX! (Quotes Track 01 in double-time rock glory!)
        let f_leit1 = b.pat(INST_FM_LEAD, 127, 6, 6, 2, &[
            (D5, 3), (F5, 1), (A5, 4), (G5, 2), (F5, 2), (E5, 4),
            (D5, 2), (E5, 2), (F5, 2), (A5, 2), (D6, 6), (C6, 2),
            (AS5, 3), (A5, 1), (G5, 2), (F5, 2), (G5, 2), (A5, 2), (E5, 4),
            (F5, 3), (E5, 1), (D5, 2), (CS5, 2), (E5, 8),
        ]);
        let f_leit2 = b.pat(INST_FM_BRASS, 126, 7, 5, 1, &[
            (D5, 3), (F5, 1), (A5, 4), (G5, 2), (A5, 2), (C6, 4),
            (AS5, 2), (A5, 2), (G5, 2), (F5, 2), (E5, 4), (CS5, 4),
            (D5, 2), (F5, 2), (A5, 2), (G5, 2), (F5, 2), (E5, 2), (D5, 2), (C5, 2),
            (AS4, 4), (A4, 4), (D5, 8),
        ]);
        // Section D: Guitar / Organ shredding solo duel
        let f_solo = b.pat(INST_FM_GUITAR, 126, 5, 6, 1, &[
            (D5, 1), (F5, 1), (A5, 1), (F5, 1), (G5, 1), (E5, 1), (CS5, 1), (A4, 1),
            (AS4, 1), (D5, 1), (F5, 1), (D5, 1), (E5, 2), (CS5, 2),
            (D5, 1), (E5, 1), (F5, 1), (G5, 1), (A5, 2), (G5, 2), (F5, 2), (E5, 2), (D5, 4),
            (C5, 1), (D5, 1), (DS5, 1), (F5, 1), (G5, 2), (F5, 2), (DS5, 2), (D5, 2), (C5, 4),
            (AS4, 2), (A4, 2), (G4, 2), (F4, 2), (E4, 2), (G4, 2), (A4, 2), (CS5, 2),
        ]);

        let f_h = b.pat(INST_FM_BRASS, 92, 10, 3, 0, &[
            (A3, 4), (D4, 4), (C4, 4), (A3, 4),
            (AS3, 4), (D4, 4), (E4, 4), (CS4, 4),
            (F4, 4), (D4, 4), (G4, 4), (E4, 4),
            (D4, 4), (CS4, 4), (A3, 8),
        ]);
        let f_choir = b.pat(INST_CHOIR_PAD, 84, 5, 3, 0, &[
            (D4, 16), (C4, 16), (AS3, 16), (A3, 16),
        ]);

        let arp_dm = b.arp_bar(INST_HARPSICHORD, 82, 11, [D4, F4, A4, D5], 1);
        let arp_bb = b.arp_bar(INST_HARPSICHORD, 82, 11, [AS3, D4, F4, AS4], 1);
        let arp_gm = b.arp_bar(INST_HARPSICHORD, 82, 11, [G3, AS3, D4, G4], 1);
        let arp_a7 = b.arp_bar(INST_HARPSICHORD, 84, 11, [A3, CS4, E4, G4], 1);
        let arp_eb = b.arp_bar(INST_HARPSICHORD, 84, 11, [DS4, G4, AS4, DS5], 1);
        let arp_c  = b.arp_bar(INST_HARPSICHORD, 82, 11, [C4, E4, G4, C5], 1);

        let bs_d  = b.bass_16th(INST_FM_SLAP_BASS, 124, D2, 0);
        let bs_c  = b.bass_16th(INST_FM_SLAP_BASS, 124, C2, 0);
        let bs_bb = b.bass_16th(INST_FM_SLAP_BASS, 124, AS2, 0);
        let bs_a  = b.bass_16th(INST_FM_SLAP_BASS, 124, A2, 0);
        let bs_g  = b.bass_16th(INST_FM_SLAP_BASS, 124, G2, 0);
        let bs_eb = b.bass_16th(INST_FM_SLAP_BASS, 124, DS2, 0);

        // 40 bars = 10 x 4-bar blocks (Intro 4 + Loop 36)
        b.push_song(SongBuilder {
            name: "The Last Seal".into(),
            step_samples: bpm_to_step(158),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(f_in), o(f_a1), o(f_a2), o(f_b1), o(f_leit1), o(f_leit2), o(f_solo), o(f_a1), o(f_b1), o(f_a2)],
                vec![o(r4),   o(f_h),  o(f_h),  o(f_h),  o(f_h),     o(f_h),     o(f_h),    o(f_h),  o(f_h),  o(f_h)],
                vec![
                    o(arp_dm), o(arp_bb), o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_c),  o(arp_bb), o(arp_a7),
                    o(arp_dm), o(arp_gm), o(arp_bb), o(arp_a7),
                    o(arp_eb), o(arp_eb), o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_c),  o(arp_bb), o(arp_a7),
                    o(arp_dm), o(arp_gm), o(arp_bb), o(arp_a7),
                    o(arp_dm), o(arp_bb), o(arp_eb), o(arp_a7),
                    o(arp_dm), o(arp_c),  o(arp_bb), o(arp_a7),
                    o(arp_eb), o(arp_eb), o(arp_gm), o(arp_a7),
                    o(arp_dm), o(arp_gm), o(arp_bb), o(arp_a7),
                ],
                vec![
                    o(bs_d),  o(bs_bb), o(bs_g),  o(bs_a),
                    o(bs_d),  o(bs_c),  o(bs_bb), o(bs_a),
                    o(bs_d),  o(bs_g),  o(bs_bb), o(bs_a),
                    o(bs_eb), o(bs_eb), o(bs_g),  o(bs_a),
                    o(bs_d),  o(bs_c),  o(bs_bb), o(bs_a),
                    o(bs_d),  o(bs_g),  o(bs_bb), o(bs_a),
                    o(bs_d),  o(bs_bb), o(bs_eb), o(bs_a),
                    o(bs_d),  o(bs_c),  o(bs_bb), o(bs_a),
                    o(bs_eb), o(bs_eb), o(bs_g),  o(bs_a),
                    o(bs_d),  o(bs_g),  o(bs_bb), o(bs_a),
                ],
                vec![o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir), o(f_choir)],
                vec![o(r4), o(r4), o(r4), o(r4), o(f_h), o(f_h), o(r4), o(r4), o(f_h), o(r4)],
                vec![
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_boss), o(dk_fill),
                    o(dk_boss), o(dk_boss), o(dk_boss), o(dk_fill),
                ],
                vec![
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_boss), o(dh_fill),
                    o(dh_crsh), o(dh_boss), o(dh_boss), o(dh_fill),
                ],
            ],
        });
    }

    // =========================================================================
    // TRACK 08: Beyond the Forgotten Sky (Ending — Radiant D Major Leitmotif Reprise!)
    // 118 BPM, 32 bars (~65.1s), emotional, triumphant finale with Bell + Strings + Brass!
    // =========================================================================
    {
        let e_in = b.pat(INST_ELECTRIC_PIANO, 114, 7, 2, 0, &[
            (D4, 4), (FS4, 4), (A4, 4), (D5, 4),
            (CS5, 4), (A4, 4), (B4, 8),
            (G4, 4), (B4, 4), (D5, 4), (B4, 4),
            (A4, 8), (E4, 8),
        ]);
        // Section A: Radiant D Major transformation of the Main Leitmotif!
        let e_a1 = b.pat(INST_FM_LEAD, 120, 6, 5, 2, &[
            (D4, 3), (FS4, 1), (A4, 4), (G4, 2), (FS4, 2), (E4, 4),
            (D4, 2), (E4, 2), (FS4, 2), (A4, 2), (D5, 6), (CS5, 2),
            (B4, 3), (A4, 1), (G4, 2), (FS4, 2), (G4, 2), (A4, 2), (E4, 4),
            (FS4, 3), (E4, 1), (D4, 2), (CS4, 2), (E4, 8),
        ]);
        let e_a2 = b.pat(INST_FM_BRASS, 120, 7, 4, 0, &[
            (D4, 3), (FS4, 1), (A4, 4), (G4, 2), (A4, 2), (B4, 4),
            (D5, 3), (E5, 1), (FS5, 4), (E5, 2), (D5, 2), (CS5, 4),
            (B4, 2), (D5, 2), (CS5, 2), (A4, 2), (G4, 2), (B4, 2), (A4, 2), (G4, 2),
            (FS4, 4), (E4, 4), (D4, 8),
        ]);
        // Section B: Bittersweet B minor -> G major reflection
        let e_b1 = b.pat(INST_SYNTH_STRINGS, 118, 6, 4, 0, &[
            (B4, 4), (D5, 4), (CS5, 4), (A4, 4),
            (G4, 4), (B4, 4), (A4, 6), (FS4, 2),
            (G4, 2), (A4, 2), (B4, 4), (A4, 2), (G4, 2), (FS4, 4),
            (E4, 4), (FS4, 4), (A4, 8),
        ]);
        let e_b2 = b.pat(INST_FM_LEAD, 124, 6, 6, 2, &[
            (D5, 3), (FS5, 1), (A5, 4), (G5, 2), (FS5, 2), (E5, 4),
            (D5, 2), (E5, 2), (FS5, 2), (A5, 2), (B5, 4), (A5, 4),
            (G5, 2), (FS5, 2), (E5, 2), (D5, 2), (CS5, 2), (D5, 2), (E5, 4),
            (FS5, 4), (E5, 4), (D5, 8),
        ]);
        // Section C: Grand Orchestral-FM Finale with Bells
        let e_c1 = b.pat(INST_BELL, 108, 7, 0, 0, &[
            (A5, 4), (FS5, 4), (D5, 4), (A4, 4),
            (B4, 4), (D5, 4), (CS5, 4), (A4, 4),
            (G4, 4), (B4, 4), (A4, 4), (FS4, 4),
            (E4, 4), (A4, 4), (D5, 8),
        ]);

        let e_str = b.pat(INST_SYNTH_STRINGS, 86, 10, 4, 0, &[
            (FS4, 16), (E4, 16), (D4, 16), (CS4, 16),
        ]);
        let e_pad = b.pat(INST_CHOIR_PAD, 80, 5, 3, 0, &[
            (A4, 16), (G4, 16), (FS4, 16), (E4, 16),
        ]);

        let arp_d  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [D4, FS4, A4, D5], 0);
        let arp_a  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [A3, CS4, E4, A4], 0);
        let arp_bm = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [B3, D4, FS4, B4], 0);
        let arp_g  = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [G3, B3, D4, G4], 0);
        let arp_em = b.arp_bar(INST_ELECTRIC_PIANO, 78, 11, [E3, G3, B3, E4], 0);

        let bs_d = b.bass_16th(INST_FM_FINGER_BASS, 112, D2, 3);
        let bs_a = b.bass_16th(INST_FM_FINGER_BASS, 112, A2, 3);
        let bs_b = b.bass_16th(INST_FM_FINGER_BASS, 112, B2, 3);
        let bs_g = b.bass_16th(INST_FM_FINGER_BASS, 112, G2, 3);
        let bs_e = b.bass_16th(INST_FM_FINGER_BASS, 112, E2, 3);

        b.push_song(SongBuilder {
            name: "Beyond the Forgotten Sky".into(),
            step_samples: bpm_to_step(118),
            loops: true,
            loop_orders: [1, 1, 4, 4, 1, 1, 4, 4],
            channels: [
                vec![o(e_in), o(e_a1), o(e_a2), o(e_b1), o(e_b2), o(e_c1), o(e_a2), o(e_b2)],
                vec![o(r4),   o(e_str),o(e_str),o(e_str),o(e_str),o(e_str),o(e_str),o(e_str)],
                vec![
                    o(arp_d),  o(arp_a),  o(arp_bm), o(arp_a),
                    o(arp_d),  o(arp_a),  o(arp_g),  o(arp_a),
                    o(arp_d),  o(arp_bm), o(arp_g),  o(arp_a),
                    o(arp_bm), o(arp_g),  o(arp_em), o(arp_a),
                    o(arp_d),  o(arp_a),  o(arp_bm), o(arp_a),
                    o(arp_g),  o(arp_a),  o(arp_d),  o(arp_a),
                    o(arp_d),  o(arp_bm), o(arp_g),  o(arp_a),
                    o(arp_g),  o(arp_a),  o(arp_d),  o(arp_d),
                ],
                vec![
                    o(bs_d), o(bs_a), o(bs_b), o(bs_a),
                    o(bs_d), o(bs_a), o(bs_g), o(bs_a),
                    o(bs_d), o(bs_b), o(bs_g), o(bs_a),
                    o(bs_b), o(bs_g), o(bs_e), o(bs_a),
                    o(bs_d), o(bs_a), o(bs_b), o(bs_a),
                    o(bs_g), o(bs_a), o(bs_d), o(bs_a),
                    o(bs_d), o(bs_b), o(bs_g), o(bs_a),
                    o(bs_g), o(bs_a), o(bs_d), o(bs_d),
                ],
                vec![o(e_pad), o(e_pad), o(e_pad), o(e_pad), o(e_pad), o(e_pad), o(e_pad), o(e_pad)],
                vec![o(r4), o(r4), o(e_c1), o(r4), o(e_c1), o(r4), o(e_c1), o(e_c1)],
                vec![
                    o(r1), o(r1), o(dk_soft), o(dk_fill),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_soft), o(dk_soft), o(dk_soft), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_rock), o(dk_fill),
                    o(dk_rock), o(dk_rock), o(dk_soft), o(dk_fill),
                ],
                vec![
                    o(r1), o(r1), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_soft), o(dh_soft), o(dh_soft), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_rock), o(dh_fill),
                    o(dh_crsh), o(dh_rock), o(dh_soft), o(dh_crsh),
                ],
            ],
        });
    }

    // =========================================================================
    // 6 JINGLES (Tracks 08..13, loops = false)
    // =========================================================================
    // 08: Ability Acquired (~4.0s triumphant Brass + Bell + Strings fanfare)
    {
        let j_lead = b.pat(INST_FM_BRASS, 124, 7, 4, 0, &[
            (D4, 2), (FS4, 2), (A4, 2), (D5, 4), (CS5, 2), (D5, 2), (E5, 2), (FS5, 6), (A5, 10),
        ]);
        let j_bell = b.pat(INST_BELL, 104, 10, 0, 0, &[
            (R, 6), (A5, 2), (FS5, 2), (A5, 2), (D6, 20),
        ]);
        let j_str = b.pat(INST_SYNTH_STRINGS, 96, 5, 3, 0, &[
            (A3, 6), (D4, 10), (FS4, 16),
        ]);
        let j_bs = b.pat(INST_FM_FINGER_BASS, 118, 8, 0, 0, &[
            (D2, 6), (A2, 4), (G2, 6), (D2, 16),
        ]);
        b.push_song(SongBuilder {
            name: "Ability Acquired".into(),
            step_samples: bpm_to_step(130),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_bell)], vec![o(j_str)], vec![o(j_bs)],
                vec![], vec![], vec![o(dk_fill), o(dk_soft)], vec![o(dh_fill), o(dh_crsh)],
            ],
        });
    }

    // 09: Item Discovered (~2.1s sparkling Electric Piano + Bell)
    {
        let j_lead = b.pat(INST_ELECTRIC_PIANO, 120, 7, 2, 0, &[
            (G4, 2), (B4, 2), (D5, 2), (FS5, 2), (G5, 8),
        ]);
        let j_bell = b.pat(INST_BELL, 108, 10, 0, 0, &[
            (R, 4), (D5, 2), (FS5, 2), (G5, 8),
        ]);
        let j_bs = b.pat(INST_FM_FINGER_BASS, 104, 8, 0, 0, &[
            (G2, 4), (D3, 4), (G2, 8),
        ]);
        b.push_song(SongBuilder {
            name: "Item Discovered".into(),
            step_samples: bpm_to_step(138),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_bell)], vec![], vec![o(j_bs)],
                vec![], vec![], vec![], vec![],
            ],
        });
    }

    // 10: Secret Room Found (~2.7s mysterious Harpsichord + Bell + Choir)
    {
        let j_lead = b.pat(INST_HARPSICHORD, 118, 7, 0, 0, &[
            (E4, 2), (GS4, 2), (B4, 2), (DS5, 2), (E5, 2), (GS5, 6), (B5, 8),
        ]);
        let j_bell = b.pat(INST_BELL, 104, 11, 0, 0, &[
            (R, 8), (E5, 4), (B5, 12),
        ]);
        let j_ch = b.pat(INST_CHOIR_PAD, 92, 5, 3, 0, &[
            (E4, 8), (GS4, 16),
        ]);
        b.push_song(SongBuilder {
            name: "Secret Room Found".into(),
            step_samples: bpm_to_step(132),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_bell)], vec![], vec![],
                vec![o(j_ch)], vec![], vec![], vec![],
            ],
        });
    }

    // 11: Boss Defeated (~4.4s victorious Guitar + Brass + Drum cadence)
    {
        let j_lead = b.pat(INST_FM_GUITAR, 124, 6, 5, 0, &[
            (E4, 2), (G4, 2), (B4, 2), (E5, 2), (D5, 2), (E5, 2), (FS5, 4),
            (G5, 4), (FS5, 2), (G5, 2), (B5, 8),
        ]);
        let j_br = b.pat(INST_FM_BRASS, 114, 10, 4, 0, &[
            (B3, 4), (E4, 4), (A4, 4), (FS4, 4),
            (G4, 4), (A4, 4), (B4, 8),
        ]);
        let j_bs = b.pat(INST_FM_SLAP_BASS, 120, 8, 0, 0, &[
            (E2, 2), (E2, 2), (G2, 2), (B2, 2), (D2, 4), (B2, 4),
            (C2, 4), (D2, 4), (E2, 8),
        ]);
        b.push_song(SongBuilder {
            name: "Boss Defeated".into(),
            step_samples: bpm_to_step(140),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_br)], vec![], vec![o(j_bs)],
                vec![], vec![], vec![o(dk_fill), o(dk_rock)], vec![o(dh_fill), o(dh_crsh)],
            ],
        });
    }

    // 12: Scenario Clear (~5.1s grand Orchestra-FM resolution)
    {
        let j_lead = b.pat(INST_FM_BRASS, 124, 6, 5, 0, &[
            (D4, 2), (FS4, 2), (A4, 4), (D5, 4), (CS5, 2), (D5, 2),
            (E5, 4), (FS5, 4), (A5, 8), (D6, 16),
        ]);
        let j_str = b.pat(INST_SYNTH_STRINGS, 108, 10, 4, 0, &[
            (A3, 4), (D4, 4), (FS4, 8),
            (G4, 4), (A4, 4), (FS4, 8), (A4, 16),
        ]);
        let j_bell = b.pat(INST_BELL, 102, 12, 0, 0, &[
            (R, 16), (E5, 4), (FS5, 4), (A5, 8), (D6, 16),
        ]);
        let j_bs = b.pat(INST_FM_FINGER_BASS, 118, 8, 0, 0, &[
            (D2, 8), (A2, 8), (G2, 8), (A2, 8), (D2, 16),
        ]);
        b.push_song(SongBuilder {
            name: "Scenario Clear".into(),
            step_samples: bpm_to_step(138),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_str)], vec![o(j_bell)], vec![o(j_bs)],
                vec![], vec![],
                vec![o(dk_rock), o(dk_fill), o(dk_soft)],
                vec![o(dh_crsh), o(dh_fill), o(dh_crsh)],
            ],
        });
    }

    // 13: Game Over (~4.2s solemn Organ + Choir + EP descent)
    {
        let j_lead = b.pat(INST_ORGAN, 112, 6, 3, 0, &[
            (D4, 4), (C4, 4), (AS3, 4), (A3, 4),
            (G3, 4), (F3, 4), (E3, 4), (D3, 4),
        ]);
        let j_ch = b.pat(INST_CHOIR_PAD, 96, 10, 3, 0, &[
            (A4, 8), (G4, 8), (F4, 8), (D4, 8),
        ]);
        let j_ep = b.pat(INST_ELECTRIC_PIANO, 94, 11, 0, 0, &[
            (F4, 4), (E4, 4), (D4, 4), (CS4, 4),
            (AS3, 4), (A3, 4), (G3, 4), (FS3, 4),
        ]);
        let j_bs = b.pat(INST_FM_FINGER_BASS, 110, 8, 0, 0, &[
            (D2, 8), (AS2, 8), (G2, 8), (D2, 8),
        ]);
        b.push_song(SongBuilder {
            name: "Game Over".into(),
            step_samples: bpm_to_step(112),
            loops: false,
            loop_orders: [0; NUM_CHANNELS],
            channels: [
                vec![o(j_lead)], vec![o(j_ch)], vec![o(j_ep)], vec![o(j_bs)],
                vec![], vec![], vec![], vec![],
            ],
        });
    }

    let _ = (tie, oe, ot, oi, C6);
    b
}

/// Compile the default 14-track `LSA2` FM soundtrack bank.
pub fn build_default_audio_bank() -> Vec<u8> {
    build_ost_builder().encode()
}

/// Export the editable soundtrack structure to human-readable JSON (LS-8.7).
pub fn export_ost_json(path: &Path) -> Result<(), String> {
    let builder = build_ost_builder();
    let mut s = String::with_capacity(64 * 1024);
    s.push_str("{\n  \"format\": \"littlesorcery-ost-v2\",\n");
    s.push_str("  \"sample_rate\": 16000,\n");
    s.push_str("  \"presets\": [\n");
    let preset_names = [
        "FM Lead", "FM Brass", "FM Electric Guitar", "FM Slap Bass", "FM Finger Bass",
        "Electric Piano", "Organ", "Bell", "Harpsichord", "Synth Strings",
        "Choir Pad", "PSG Lead", "Kick", "Snare", "Hi-hat", "Tom", "Cymbal",
    ];
    for (i, pn) in preset_names.iter().enumerate() {
        s.push_str(&format!(
            "    {{ \"id\": {i}, \"name\": \"{pn}\" }}{}\n",
            if i + 1 < preset_names.len() { "," } else { "" }
        ));
    }
    s.push_str("  ],\n  \"patterns\": [\n");
    for (i, pat) in builder.patterns.iter().enumerate() {
        s.push_str("    [");
        for (j, b) in pat.iter().enumerate() {
            if j > 0 { s.push(','); }
            s.push_str(&b.to_string());
        }
        s.push(']');
        if i + 1 < builder.patterns.len() { s.push(','); }
        s.push('\n');
    }
    s.push_str("  ],\n  \"songs\": [\n");
    for (si, song) in builder.songs.iter().enumerate() {
        s.push_str("    {\n");
        s.push_str(&format!("      \"id\": {si},\n"));
        s.push_str(&format!("      \"name\": \"{}\",\n", song.name));
        s.push_str(&format!("      \"step_samples\": {},\n", song.step_samples));
        s.push_str(&format!("      \"loops\": {},\n", song.loops));
        s.push_str("      \"loop_orders\": [");
        for c in 0..NUM_CHANNELS {
            if c > 0 { s.push(','); }
            s.push_str(&song.loop_orders[c].to_string());
        }
        s.push_str("],\n      \"channels\": [\n");
        for c in 0..NUM_CHANNELS {
            s.push_str("        [");
            for (k, e) in song.channels[c].iter().enumerate() {
                if k > 0 { s.push(','); }
                s.push_str(&format!("[{},{},{}]", e.pat, e.transpose, e.inst));
            }
            s.push(']');
            if c + 1 < NUM_CHANNELS { s.push(','); }
            s.push('\n');
        }
        s.push_str("      ]\n    }");
        if si + 1 < builder.songs.len() { s.push(','); }
        s.push('\n');
    }
    s.push_str("  ]\n}\n");

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(path, s).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Compile an editable JSON soundtrack file into a validated `LSA2` binary bank (LS-8.7).
pub fn compile_ost_json(src: &str) -> Result<Vec<u8>, String> {
    let root = Json::parse(src)?;
    let mut b = BankBuilder::new();
    for pv in root.req("patterns")?.as_arr()? {
        let mut pat = Vec::new();
        for bv in pv.as_arr()? {
            pat.push(bv.as_i64()? as u8);
        }
        if pat.last().copied() != Some(CMD_END) {
            pat.push(CMD_END);
        }
        b.patterns.push(pat);
    }
    for sv in root.req("songs")?.as_arr()? {
        let name = sv.req_str("name")?.to_string();
        let step_samples = sv.req_u16("step_samples")?;
        let loops = match sv.req("loops")? {
            Json::Bool(v) => *v,
            Json::Int(n) => *n != 0,
            _ => return Err("loops must be bool".into()),
        };
        let lo_arr = sv.req("loop_orders")?.as_arr()?;
        if lo_arr.len() != NUM_CHANNELS {
            return Err("loop_orders must have 8 entries".into());
        }
        let mut loop_orders = [0u8; NUM_CHANNELS];
        for c in 0..NUM_CHANNELS {
            loop_orders[c] = lo_arr[c].as_i64()? as u8;
        }
        let ch_arr = sv.req("channels")?.as_arr()?;
        if ch_arr.len() != NUM_CHANNELS {
            return Err("channels must have 8 entries".into());
        }
        let mut channels: [Vec<OrderEntry>; NUM_CHANNELS] = Default::default();
        for c in 0..NUM_CHANNELS {
            for ev in ch_arr[c].as_arr()? {
                let triple = ev.as_arr()?;
                if triple.len() != 3 {
                    return Err("order entry must be [pat, transpose, inst]".into());
                }
                channels[c].push(OrderEntry {
                    pat: triple[0].as_i64()? as u16,
                    transpose: triple[1].as_i64()? as i8,
                    inst: triple[2].as_i64()? as u8,
                });
            }
        }
        b.push_song(SongBuilder {
            name,
            step_samples,
            loops,
            loop_orders,
            channels,
        });
    }
    let bytes = b.encode();
    if !AudioBank::validate(&bytes) {
        return Err("compiled LSA2 failed validation".into());
    }
    Ok(bytes)
}

/// Metrics returned for each WAV rendered directly from the real `littlesorcery-fm` engine.
pub struct WavMetrics {
    pub track_id: u8,
    #[allow(dead_code)]
    pub slug: &'static str,
    pub title: &'static str,
    pub duration_sec: f64,
    pub loop_verified: bool,
    pub peak: i16,
    pub rms: f64,
    pub clipped_samples: usize,
    pub file_bytes: usize,
}

fn write_wav_stereo_16k(path: &Path, pcm_le: &[u8]) -> Result<usize, String> {
    let data_len = pcm_le.len() as u32;
    let riff_len = 36 + data_len;
    let mut wav = Vec::with_capacity(44 + pcm_le.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes());  // PCM format
    wav.extend_from_slice(&2u16.to_le_bytes());  // 2 channels (stereo)
    wav.extend_from_slice(&16_000u32.to_le_bytes()); // 16,000 Hz
    wav.extend_from_slice(&(16_000u32 * 4).to_le_bytes()); // byte rate
    wav.extend_from_slice(&4u16.to_le_bytes());  // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm_le);
    fs::write(path, &wav).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(wav.len())
}

/// Render ALL 8 OST tracks + 6 jingles directly through `littlesorcery_fm::AudioMixer` into WAVs
/// and verify loop points, zero clipping, peak headroom, and RMS energy (LS-8.8).
pub fn render_all_ost_wavs(bank_bytes: &[u8], out_dir: &Path) -> Result<Vec<WavMetrics>, String> {
    let bank = AudioBank::parse(bank_bytes).ok_or("invalid LSA2 bank")?;
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let mut results = Vec::new();

    for info in &OST_TRACKS {
        if u16::from(info.id) >= bank.song_count() {
            continue;
        }
        let mut mixer = AudioMixer::new();
        mixer.set_rate(16_000);
        mixer.reset_song(bank, info.id);

        let mut pcm = Vec::new();
        let mut chunk = [0u8; 2048]; // 512 stereo frames = 32 ms
        let max_chunks = if info.loops { 3200 } else { 400 }; // cap at ~102s for loops, ~12.8s for jingles
        let mut loop_verified = !info.loops;
        let mut post_loop_chunks = 0usize;

        for _ in 0..max_chunks {
            mixer.render_pcm(bank, &mut chunk);
            pcm.extend_from_slice(&chunk);
            if info.loops {
                if mixer.loop_count() >= 1 {
                    loop_verified = true;
                    post_loop_chunks += 1;
                    // Render ~4 seconds past the loop seam so listeners can hear seamless looping!
                    if post_loop_chunks >= 125 {
                        break;
                    }
                }
            } else if mixer.song_finished() {
                // Render ~0.6s release tail after jingle finishes
                post_loop_chunks += 1;
                if post_loop_chunks >= 20 {
                    break;
                }
            }
        }

        // Apply gentle 1.5s fade-out at end of looped audition WAVs
        if info.loops && pcm.len() > 16_000 * 4 * 2 {
            let fade_frames = 24_000usize; // 1.5 s
            let total_frames = pcm.len() / 4;
            let start_frame = total_frames.saturating_sub(fade_frames);
            for f in start_frame..total_frames {
                let rem = (total_frames - f) as i64;
                let off = f * 4;
                let l = i16::from_le_bytes([pcm[off], pcm[off + 1]]) as i64;
                let r = i16::from_le_bytes([pcm[off + 2], pcm[off + 3]]) as i64;
                let l2 = ((l * rem) / fade_frames as i64) as i16;
                let r2 = ((r * rem) / fade_frames as i64) as i16;
                pcm[off..off + 2].copy_from_slice(&l2.to_le_bytes());
                pcm[off + 2..off + 4].copy_from_slice(&r2.to_le_bytes());
            }
        }

        // Compute objective DSP metrics
        let mut peak = 0i32;
        let mut sum_sq = 0f64;
        let mut clipped = 0usize;
        let samples = pcm.len() / 2;
        for pair in pcm.chunks_exact(2) {
            let s = i16::from_le_bytes([pair[0], pair[1]]);
            let a = i32::from(s).abs();
            if a > peak { peak = a; }
            if a >= 32_760 { clipped += 1; }
            let nf = f64::from(s) / 32768.0;
            sum_sq += nf * nf;
        }
        let rms = (sum_sq / samples.max(1) as f64).sqrt();
        let duration_sec = (pcm.len() / 4) as f64 / 16_000.0;

        let wav_path = out_dir.join(format!("{}.wav", info.slug));
        let file_bytes = write_wav_stereo_16k(&wav_path, &pcm)?;

        results.push(WavMetrics {
            track_id: info.id,
            slug: info.slug,
            title: info.title,
            duration_sec,
            loop_verified,
            peak: peak as i16,
            rms,
            clipped_samples: clipped,
            file_bytes,
        });
    }

    Ok(results)
}
