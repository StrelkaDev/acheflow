//! Fixed 20 ms simulation shared by the compositor and stereo mixer.
//! Seeking replays at most one round, even after a long pause.
use super::gpu::SourceFrame;
use acheflow_media_api::{
    audio::{AUDIO_FRAMES, AUDIO_RATE},
    workspace::Resolution,
};
use image::RgbImage;
use std::sync::{Arc, LazyLock};

const ROUND: u64 = 850;
const COLORS: [[u8; 3]; 6] = [
    [42, 240, 222],
    [255, 72, 152],
    [255, 203, 49],
    [143, 114, 255],
    [149, 255, 69],
    [255, 94, 42],
];
const WHITE: [u8; 3] = [238, 248, 255];
type Point = (i32, i32);

// Integer motion keeps random access identical on the audio and video threads.
fn swing(t: u64, period: u64, radius: i32) -> i32 {
    let phase = ((t + period / 4) % period) as i32;
    radius - (phase - period as i32 / 2).abs() * 4 * radius / period as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Pattern {
    #[default]
    Fleet,
    Chevron,
    Weave,
    Manta,
    Titan,
}
impl Pattern {
    fn wave(w: u64) -> Self {
        if w % 3 == 2 {
            if w % 6 == 2 { Self::Manta } else { Self::Titan }
        } else {
            [Self::Fleet, Self::Chevron, Self::Weave][((w - w / 3) % 3) as usize]
        }
    }
    fn boss(self) -> bool {
        matches!(self, Self::Manta | Self::Titan)
    }
    fn formation(self) -> Vec<Point> {
        match self {
            Self::Manta | Self::Titan => vec![(640, 234)],
            Self::Fleet => (0..32)
                .map(|i| (164 + i % 8 * 136, 142 + i / 8 * 74))
                .collect(),
            Self::Chevron => (0..27)
                .map(|i: i32| {
                    (
                        160 + i % 9 * 120,
                        143 + (4 - (i % 9 - 4).abs()) * 28 + i / 9 * 76,
                    )
                })
                .collect(),
            Self::Weave => (0..28)
                .map(|i| (190 + i % 7 * 150, 145 + i / 7 * 86))
                .collect(),
        }
    }
}
const ARMOR: u8 = 40;

#[derive(Default)]
pub struct Arcade {
    tick: u64,
    ship: i32,
    enemies: Vec<Point>,
    shots: Vec<Point>,
    bombs: Vec<(Point, i32)>,
    pattern: Pattern,
    armor: u8,
    shields: u8,
    damage: Option<u64>,
    volley: Option<u64>,
    sparks: Vec<(Point, u64)>,
    dead: bool,
    fired: Option<u64>,
    hit: Option<u64>,
    frame: u64,
}
impl Arcade {
    fn seek(&mut self, tick: u64) {
        let start = tick / ROUND * ROUND;
        if self.ship == 0 || self.tick > tick || self.tick < start {
            let pattern = Pattern::wave(start / ROUND);
            *self = Self {
                tick: start,
                ship: 640,
                frame: self.frame,
                pattern,
                armor: ARMOR,
                shields: 3,
                enemies: pattern.formation(),
                ..Default::default()
            };
        }
        while self.tick < tick {
            self.tick += 1;
            self.step();
        }
    }
    fn step(&mut self) {
        let t = self.tick % ROUND;
        self.sparks.retain(|(_, at)| self.tick - at < 16);
        if self.dead || self.enemies.is_empty() {
            return;
        }
        let wave = self.tick / ROUND;
        let boss = self.pattern.boss();
        let rage = self.armor <= ARMOR / 2;
        let dir = if (wave / 3).is_multiple_of(2) { 1 } else { -1 };
        let boss_x = |at| {
            let (period, radius) = if self.pattern == Pattern::Manta {
                (300, 390)
            } else {
                (400, 320)
            };
            let cycle = wave / 6;
            let heading = if cycle.is_multiple_of(2) { dir } else { -dir };
            640 + heading * swing(at, period - 20 * (cycle % 4), radius)
        };
        let pattern = self.pattern;
        let offset = |at, y| {
            dir * match pattern {
                Pattern::Fleet => swing(at, 160, 80),
                Pattern::Chevron => swing(at, 200, 100),
                Pattern::Weave => {
                    swing(at, 180, 135) * if ((y - 145) / 86) % 2 == 0 { 1 } else { -1 }
                }
                Pattern::Manta | Pattern::Titan => 0,
            }
        };
        for (x, y) in &mut self.enemies {
            *x += offset(t, *y) - offset(t - 1, *y);
            match pattern {
                Pattern::Fleet => {
                    if t.is_multiple_of(80) {
                        *y += 18;
                    }
                }
                Pattern::Chevron => *y += dir * (swing(t, 112, 28) - swing(t - 1, 112, 28)),
                Pattern::Weave => {}
                Pattern::Manta | Pattern::Titan => {
                    *x = boss_x(t);
                    *y = 234
                        + if pattern == Pattern::Manta {
                            swing(t, 152, 46)
                        } else {
                            swing(t, 180, 48)
                        };
                }
            }
        }
        let cadence = match self.pattern {
            Pattern::Manta => {
                if rage {
                    25
                } else {
                    38
                }
            }
            Pattern::Titan => {
                if rage {
                    30
                } else {
                    44
                }
            }
            _ => 24 - wave % 5,
        };
        if t % cadence == 1 {
            let (x, y) =
                self.enemies[((t / cadence * 13 + wave * 7) % self.enemies.len() as u64) as usize];
            if boss {
                self.volley = Some(self.tick);
            }
            match self.pattern {
                Pattern::Manta => {
                    let spread = if rage { 2 } else { 1 };
                    for i in -spread..=spread {
                        self.bombs.push(((x, y + 36), i * 3));
                    }
                }
                Pattern::Titan => {
                    for i in [-1, 1] {
                        self.bombs.push(((x + i * 87, y + 40), 0));
                    }
                    if rage {
                        self.bombs
                            .push(((x, y + 40), ((self.ship - x) / 48).clamp(-5, 5)));
                    }
                }
                _ => self.bombs.push((
                    (x, y),
                    if self.pattern == Pattern::Chevron {
                        ((self.ship - x) / 50).clamp(-4, 4)
                    } else {
                        0
                    },
                )),
            }
        }
        for ((x, y), vx) in &mut self.bombs {
            *x += *vx;
            *y += 8;
        }
        self.bombs
            .retain(|&((x, y), _)| y < 650 && (0..1280).contains(&x));
        // Prioritize an incoming bolt over lining up the nearest target.
        let mut goal = if boss {
            boss_x(t + 15)
        } else {
            let &(x, y) = self
                .enemies
                .iter()
                .min_by_key(|(x, y)| (x - self.ship).abs() - y / 5)
                .unwrap();
            let lead = ((580 - y) / 20) as u64;
            x + (offset(t + lead, y) - offset(t, y)) * 2 / 3
        };
        if let Some((x, _)) = self
            .bombs
            .iter()
            .map(|&((x, y), vx)| (x + vx * ((610 - y) / 8), y))
            .filter(|&(x, y)| y > 562 + (wave % 4) as i32 * 8 && (x - self.ship).abs() < 45)
            .max_by_key(|p| p.1)
        {
            goal = x + if x >= self.ship { -64 } else { 64 };
        }
        self.ship = (self.ship + (goal - self.ship).clamp(-10, 10)).clamp(50, 1230);
        if t % (if boss || pattern == Pattern::Fleet {
            18
        } else {
            19 + wave % 2
        }) == 1
        {
            self.shots.push((self.ship, 580));
            self.fired = Some(self.tick)
        }
        self.shots.retain_mut(|(x, y)| {
            *y -= 20;
            if let Some(i) = self.enemies.iter().position(|(ex, ey)| {
                if boss {
                    (*x - ex).abs() < 98 && (*y - ey).abs() < 40
                } else {
                    (*x - ex).abs() < 32 && (*y - ey).abs() < 22
                }
            }) {
                if boss {
                    self.armor -= 1;
                }
                if !boss || self.armor == 0 {
                    let center = self.enemies.swap_remove(i);
                    self.sparks.push((center, self.tick));
                    if boss {
                        for i in -3..=3 {
                            self.sparks
                                .push(((center.0 + i * 32, center.1 + i % 2 * 28), self.tick));
                        }
                    }
                } else {
                    self.sparks.push(((*x, *y), self.tick));
                }
                self.hit = Some(self.tick);
                false
            } else {
                *y > 88
            }
        });
        let struck = self
            .bombs
            .iter()
            .any(|&((x, y), _)| (x - self.ship).abs() < 19 && (y - 610).abs() < 21);
        if !self.enemies.is_empty()
            && ((struck && self.damage.is_none_or(|at| self.tick - at > 42)) || t == ROUND - 60)
        {
            self.damage = Some(self.tick);
            self.shields = self.shields.saturating_sub(1);
            self.dead = self.shields == 0 || t == ROUND - 60;
            self.sparks.push(((self.ship, 610), self.tick));
        }
        if self.dead || self.enemies.is_empty() {
            self.bombs.clear();
            self.shots.clear();
        }
    }

    pub fn audio(&mut self, tick: u64) -> Vec<i16> {
        self.seek(tick);
        let mut pcm = vec![0; AUDIO_FRAMES * 2];
        for (at, hz, len) in [
            (self.fired, 840., 0.07),
            (
                self.hit,
                if self.armor == 0 { 92. } else { 440. },
                if self.armor == 0 { 0.6 } else { 0.14 },
            ),
            (self.damage, 145., 0.24),
            (
                self.volley,
                if self.pattern == Pattern::Manta {
                    320.
                } else {
                    190.
                },
                0.18,
            ),
        ] {
            let Some(at) = at else { continue };
            let age = (tick - at) as f32 * 0.02;
            if age >= len {
                continue;
            }
            for (i, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let s = age + i as f32 / AUDIO_RATE as f32;
                let phase = std::f32::consts::TAU * hz * s * (1. - 0.35 * s / len);
                let sample = (3000. * phase.sin() * (1. - s / len).max(0.).powi(2)) as i16;
                let mixed = pair[0] + sample;
                pair.fill(mixed);
            }
        }
        mix_ambient(tick, &mut pcm);
        pcm
    }

    fn draw_boss(&self, im: &mut RgbImage, x: i32, y: i32, color: [u8; 3]) {
        let manta = self.pattern == Pattern::Manta;
        let dark = [22, 26, 58];
        let hot = if self.armor <= ARMOR / 2 {
            COLORS[5]
        } else {
            color
        };
        label(
            im,
            32,
            101,
            3,
            if manta { "BOSS  MANTA" } else { "BOSS  TITAN" },
            hot,
        );
        for i in 0..ARMOR {
            rect(
                im,
                266 + i32::from(i) * 19,
                105,
                16,
                10,
                if i < self.armor { hot } else { [40, 50, 78] },
            );
        }
        for d in [-1, 1] {
            for i in 0..6 {
                let offset = if manta {
                    -i * 7 + swing(self.tick, 64, 3) * i
                } else {
                    (i % 2) * 8
                };
                let h = if manta { 58 - i * 7 } else { 58 };
                let left = x + d * (36 + 14 * i) - 7;
                rect(im, left, y + offset - h / 2, 14, h, hot);
                rect(im, left, y + offset - h / 2 + 6, 14, h - 14, dark);
                rect(im, left + 3, y + offset - 3, 8, 6, WHITE);
            }
            if !manta {
                rect(im, x + d * 87 - 11, y + 12, 22, 32, hot);
                rect(im, x + d * 87 - 6, y + 33, 12, 12, WHITE);
            }
        }
        for (r, c) in [(42, hot), (34, dark), (22, COLORS[1]), (12, WHITE)] {
            rect(im, x - r, y - r + 8, 2 * r, 2 * r - 16, c);
            rect(im, x - r + 8, y - r, 2 * r - 16, 2 * r, c);
        }
    }

    pub fn render(&mut self, time: f64) -> SourceFrame {
        let ms = (time * 1000.) as u64;
        self.seek(ms / 20);
        let wave = self.tick / ROUND;
        self.frame += 1;
        let mut im = RgbImage::new(1280, 720);
        for (y, row) in im.as_mut().as_chunks_mut::<3840>().0.iter_mut().enumerate() {
            let c = [6 + (y / 120) as u8, 10, 23 + (y / 18) as u8];
            row[..3].copy_from_slice(&c);
            let mut n = 3;
            while n < 3840 {
                let k = n.min(3840 - n);
                row.copy_within(..k, n);
                n += k;
            }
        }
        for i in 1..220u64 {
            let x = (i * 7919 % 1260 + 10) as i32;
            let y = ((i * i * 31 + ms / (5 + i % 13)) % 550 + 96) as i32;
            rect(&mut im, x, y, 1 + (i % 3) as i32, 2, [78, 96, 148]);
        }
        let color = COLORS[(wave % 6) as usize];
        for i in 0..3 {
            rect(
                &mut im,
                32 + i * 26,
                634,
                21,
                6,
                if i < self.shields as i32 {
                    COLORS[0]
                } else {
                    [45, 55, 80]
                },
            );
        }
        for &(x, y) in &self.enemies {
            if self.pattern.boss() {
                self.draw_boss(&mut im, x, y, color);
                continue;
            }
            let wing = if (self.tick / 12).is_multiple_of(2) {
                0
            } else {
                6
            };
            rect(&mut im, x - 22, y - 12, 44, 24, color);
            rect(&mut im, x - 10, y - 20, 20, 40, color);
            for sign in [-1, 1] {
                rect(&mut im, x + sign * 27 - 4, y - 15 + wing, 8, 24, color);
                rect(&mut im, x + sign * 13 - 5, y - 5, 10, 9, [7, 12, 30]);
            }
        }
        for &(x, y) in &self.shots {
            rect(&mut im, x - 2, y - 9, 4, 19, WHITE)
        }
        for &((x, y), _) in &self.bombs {
            rect(&mut im, x - 4, y - 7, 8, 15, COLORS[1])
        }
        for &((x, y), at) in &self.sparks {
            let r = (self.tick - at) as i32 * 4;
            for (a, b) in [(0, 1), (1, 1), (1, 0), (1, -1)] {
                for d in [-r, r] {
                    rect(&mut im, x + d * a, y + d * b, 6, 6, COLORS[2])
                }
            }
        }
        if !self.dead {
            static LOGO: LazyLock<image::RgbaImage> = LazyLock::new(|| {
                image::load_from_memory(include_bytes!("arcade-logo.png"))
                    .unwrap()
                    .into_rgba8()
            });
            for (x, y, p) in LOGO.enumerate_pixels() {
                if p[3] > 100 {
                    im.put_pixel(
                        self.ship as u32 - 17 + x,
                        587 + y,
                        image::Rgb([p[0], p[1], p[2]]),
                    );
                }
            }
        }
        if self.dead || self.enemies.is_empty() {
            rect(&mut im, 416, 304, 448, 72, [8, 14, 30]);
            label(
                &mut im,
                460,
                322,
                5,
                if self.dead { "RESTART" } else { "WAVE CLEAR" },
                WHITE,
            );
        }
        label(&mut im, 32, 28, 4, "ACHEFLOW", WHITE);
        label(&mut im, 264, 28, 4, "ARCADE", color);
        label(
            &mut im,
            505,
            28,
            4,
            &format!(
                "{:02}:{:02}:{:02}.{:03}",
                ms / 3600000,
                ms / 60000 % 60,
                ms / 1000 % 60,
                ms % 1000
            ),
            WHITE,
        );
        label(
            &mut im,
            910,
            32,
            3,
            &format!("FRAME {:09}", self.frame),
            WHITE,
        );
        for (i, c) in COLORS.iter().enumerate() {
            rect(&mut im, 32 + i as i32 * 203, 78, 201, 5, *c);
        }
        label(&mut im, 32, 671, 3, &format!("WAVE {:04}", wave + 1), color);
        label(
            &mut im,
            276,
            671,
            3,
            concat!("OPEN SOURCE STUDIO  V", env!("CARGO_PKG_VERSION")),
            WHITE,
        );
        label(
            &mut im,
            830,
            674,
            2,
            "GITHUB.COM/STRELKADEV/ACHEFLOW",
            WHITE,
        );
        SourceFrame {
            image: Arc::new(im),
            alpha: None,
            size: Resolution {
                width: 1280,
                height: 720,
            },
        }
    }
}
// 80 BPM, one bar per chord. Derive phase from the shared clock, so a
// monitor joining mid-song hears the same notes even after a round reset.
const BAR_TICKS: u64 = 150;
const CHORDS: [[u8; 5]; 8] = [
    // Bass, then four pad voices (MIDI notes).
    [33, 52, 55, 60, 71], // Am9
    [29, 53, 57, 60, 64], // Fmaj7
    [36, 52, 55, 62, 67], // Cadd9
    [31, 50, 55, 60, 65], // G7sus4
    [33, 52, 57, 60, 67], // Am7
    [38, 53, 57, 60, 64], // Dm9
    [29, 52, 57, 60, 67], // Fmaj9
    [31, 50, 57, 59, 67], // Gadd9
];

fn mix_ambient(tick: u64, pcm: &mut [i16]) {
    use std::f32::consts::TAU;
    let bar = ((tick / BAR_TICKS) % CHORDS.len() as u64) as usize;
    let offset = (tick % BAR_TICKS) as usize * AUDIO_FRAMES;
    let rate = AUDIO_RATE as f32;
    let seconds = BAR_TICKS as f32 * AUDIO_FRAMES as f32 / rate;
    // Crossfade the previous pad for one beat, including across the loop.
    for tail in [false, true] {
        let index = if tail {
            (bar + CHORDS.len() - 1) % CHORDS.len()
        } else {
            bar
        };
        let omega = CHORDS[index].map(|note| TAU * 440. * 2f32.powf((note as f32 - 69.) / 12.));
        for (i, pair) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let time = (offset + i) as f32 / rate;
            let fade = (4. * time / seconds).min(1.);
            if tail && fade >= 1. {
                break;
            }
            let gain = if tail { 1. - fade } else { fade };
            let t = if tail { time + seconds } else { time };
            let beat = TAU * 4. * t / seconds;
            let bass = omega[0] * t;
            let pulse = (bass.sin() + 0.28 * (2. * bass).sin()) * (206. - 54. * beat.cos());
            let mut stereo = [pulse; 2];
            for &freq in &omega[1..] {
                let phase = freq * t;
                let center = 80. * phase.sin() + 20. * (phase * 2.).sin();
                stereo[0] += center + 48. * (phase * 0.997).sin();
                stereo[1] += center + 48. * (phase * 1.003).sin();
            }
            // Soft eighth-note plucks with alternating stereo emphasis.
            let step = 8. * t / seconds;
            let note = [1, 3, 2, 4, 3, 2, 4, 2][step as usize % 8];
            let age = step.fract();
            let pluck = 175.
                * (age * 18.).min(1.)
                * (1. - age).powi(3)
                * (omega[note] * 2. * age * seconds / 8.).sin();
            stereo[0] += pluck * (0.7 + 0.3 * beat.cos());
            stereo[1] += pluck * (0.7 - 0.3 * beat.cos());
            for (out, sample) in pair.iter_mut().zip(stereo) {
                *out += (sample * gain) as i16;
            }
        }
    }
}

fn rect(im: &mut RgbImage, x: i32, y: i32, w: i32, h: i32, c: [u8; 3]) {
    for j in y.max(0)..(y + h).min(720) {
        for i in x.max(0)..(x + w).min(1280) {
            im.put_pixel(i as u32, j as u32, image::Rgb(c))
        }
    }
}
fn label(im: &mut RgbImage, mut x: i32, y: i32, k: i32, s: &str, c: [u8; 3]) {
    for ch in s.bytes() {
        let bits = match ch {
            b'A' => 0x7e1111117e,
            b'B' => 0x7f49494936,
            b'C' => 0x3e41414122,
            b'D' => 0x7f4141221c,
            b'E' => 0x7f49494941,
            b'F' => 0x7f09090901,
            b'G' => 0x3e41415132,
            b'H' => 0x7f0808087f,
            b'I' => 0x00417f4100,
            b'K' => 0x7f08142241,
            b'L' => 0x7f40404040,
            b'M' => 0x7f020c027f,
            b'N' => 0x7f0408107f,
            b'O' => 0x3e4141413e,
            b'P' => 0x7f09090906,
            b'R' => 0x7f09192946,
            b'S' => 0x2649494932,
            b'T' => 0x01017f0101,
            b'U' => 0x3f4040403f,
            b'V' => 0x1f2040201f,
            b'W' => 0x7f2018207f,
            b'0'..=b'9' => [
                0x3e4549513e,
                0x00427f4000,
                0x6249515146,
                0x2241494936,
                0x1814127f10,
                0x2745454539,
                0x3e49494930,
                0x0171090503,
                0x3649494936,
                0x064949493e,
            ][(ch - b'0') as usize],
            b':' => 0x00363600u64,
            b'.' => 0x00606000,
            b'/' => 0x4020100804,
            _ => 0,
        };
        for i in 0..5 {
            for j in 0..7 {
                if bits & (1 << ((4 - i) * 8 + j)) != 0 {
                    rect(im, x + i * k, y + j * k, k, k, c)
                }
            }
        }
        x += 6 * k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arcade_restarts_and_keeps_audio_in_sync() {
        let mut game = Arcade::default();
        let mut mixer = Arcade::default();
        let mut losses = 0;
        for wave in 0..12 {
            let start = wave * ROUND;
            game.seek(start);
            assert_eq!(game.enemies.len(), Pattern::wave(wave).formation().len());
            assert!(!game.dead);
            let mut bed = vec![0; AUDIO_FRAMES * 2];
            mix_ambient(start + 1, &mut bed);
            assert_ne!(mixer.audio(start + 1), bed);
            for t in 1..ROUND {
                game.seek(start + t);
                if game.dead || game.enemies.is_empty() {
                    losses += usize::from(game.dead);
                    break;
                }
            }
            assert!(game.dead || game.enemies.is_empty());
            assert_eq!(game.audio(start + 730), mixer.audio(start + 730));
            assert_eq!(game.enemies, mixer.enemies);
        }
        assert!((1..12).contains(&losses));
    }
    #[test]
    fn boss_attacks_change_at_half_armor_and_replay_after_seeking() {
        for (wave, pattern, opening, rage) in [(2, Pattern::Manta, 3, 5), (5, Pattern::Titan, 2, 3)]
        {
            let start = wave * ROUND;
            let mut game = Arcade::default();
            game.seek(start + 1);
            assert_eq!(game.pattern, pattern);
            assert_eq!(game.bombs.len(), opening);
            let mut second_phase = false;
            for t in 2..ROUND {
                let before = game.bombs.iter().filter(|((_, y), _)| *y + 8 < 650).count();
                game.seek(start + t);
                if game.armor < ARMOR / 2 && game.volley == Some(start + t) {
                    assert_eq!(game.bombs.len(), before + rage);
                    let mut replay = Arcade::default();
                    replay.seek(start + ROUND);
                    assert_eq!(game.audio(start + t), replay.audio(start + t));
                    assert_eq!(game.bombs, replay.bombs);
                    assert_eq!(game.armor, replay.armor);
                    second_phase = true;
                    break;
                }
            }
            assert!(second_phase);
            game.seek(start + ROUND - 1);
            assert_eq!(game.armor, 0);
            assert!(game.enemies.is_empty() && !game.dead);
        }
    }

    #[test]
    fn ambient_is_quiet_stereo_and_continuous_across_rounds_and_loop() {
        let mut block = [0; AUDIO_FRAMES * 2];
        let mut last = [0i16; 2];
        let mut peak = 0;
        let mut stereo = false;
        for tick in 0..=BAR_TICKS * CHORDS.len() as u64 {
            block.fill(0);
            mix_ambient(tick, &mut block);
            for &pair in block.as_chunks::<2>().0 {
                if tick != 0 || peak > 0 {
                    for (a, b) in pair.into_iter().zip(last) {
                        assert!(a.abs_diff(b) < 100);
                    }
                }
                stereo |= pair[0] != pair[1];
                peak = peak.max(pair[0].abs()).max(pair[1].abs());
                last = pair;
            }
        }
        assert!(stereo && (300..1100).contains(&peak));
        assert_eq!(Arcade::default().audio(0), block);
    }

    #[test]
    fn arcade_frame() {
        let mut game = Arcade::default();
        let frame = game.render(2.42);
        assert_eq!(frame.image.dimensions(), (1280, 720));
        assert_eq!(frame.image.get_pixel(272, 28).0, COLORS[0]);
        assert_eq!(game.render(17.).image.get_pixel(272, 28).0, COLORS[1]);
        assert_ne!(frame.image, game.render(3600.5).image);
    }
}
