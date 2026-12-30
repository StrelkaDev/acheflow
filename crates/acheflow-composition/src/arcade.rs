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

#[derive(Default)]
pub struct Arcade {
    tick: u64,
    ship: i32,
    enemies: Vec<Point>,
    shots: Vec<Point>,
    bombs: Vec<Point>,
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
            *self = Self {
                tick: start,
                ship: 640,
                frame: self.frame,
                enemies: (0..32)
                    .map(|i| (164 + i % 8 * 136, 142 + i / 8 * 74))
                    .collect(),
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
        let dx = if (t + 40) % 160 < 80 { 2 } else { -2 };
        for (x, y) in &mut self.enemies {
            *x += dx;
            if t.is_multiple_of(80) {
                *y += 18
            }
        }
        if t % 24 == 1 {
            let i = ((t / 24 * 13 + self.tick / ROUND * 7) % self.enemies.len() as u64) as usize;
            self.bombs.push(self.enemies[i]);
        }
        for (_, y) in &mut self.bombs {
            *y += 8
        }
        self.bombs.retain(|&(_, y)| y < 650);
        // Prioritize an incoming bolt over lining up the nearest target.
        let mut goal = self
            .enemies
            .iter()
            .min_by_key(|(x, y)| (x - self.ship).abs() - y / 5)
            .unwrap()
            .0;
        if let Some(&(x, _)) = self
            .bombs
            .iter()
            .filter(|&&(x, y)| y > 522 && (x - self.ship).abs() < 45)
            .max_by_key(|p| p.1)
        {
            goal = x + if x >= self.ship { -64 } else { 64 };
        }
        self.ship = (self.ship + (goal - self.ship).clamp(-10, 10)).clamp(50, 1230);
        if t % 14 == 1 {
            self.shots.push((self.ship, 580));
            self.fired = Some(self.tick)
        }
        self.shots.retain_mut(|(x, y)| {
            *y -= 20;
            if let Some(i) = self
                .enemies
                .iter()
                .position(|(ex, ey)| (*x - ex).abs() < 32 && (*y - ey).abs() < 22)
            {
                self.sparks.push((self.enemies.swap_remove(i), self.tick));
                self.hit = Some(self.tick);
                false
            } else {
                *y > 88
            }
        });
        if self
            .bombs
            .iter()
            .any(|&(x, y)| (x - self.ship).abs() < 19 && (y - 610).abs() < 21)
            || (t == ROUND - 60 && !self.enemies.is_empty())
        {
            self.dead = true;
            self.hit = Some(self.tick);
            self.sparks.push(((self.ship, 610), self.tick));
        }
    }

    pub fn audio(&mut self, tick: u64) -> Vec<i16> {
        self.seek(tick);
        let mut pcm = vec![0; AUDIO_FRAMES * 2];
        for (at, hz, len) in [
            (self.fired, 840., 0.07),
            (self.hit, if self.dead { 145. } else { 440. }, 0.14),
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
        pcm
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
        for &(x, y) in &self.enemies {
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
        for &(x, y) in &self.bombs {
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
            assert_eq!(game.enemies.len(), 32);
            assert!(!game.dead);
            assert!(mixer.audio(start + 1).iter().any(|&v| v != 0));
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
    fn arcade_frame() {
        let mut game = Arcade::default();
        let frame = game.render(2.42);
        assert_eq!(frame.image.dimensions(), (1280, 720));
        assert_eq!(frame.image.get_pixel(272, 28).0, COLORS[0]);
        assert_eq!(game.render(17.).image.get_pixel(272, 28).0, COLORS[1]);
        assert_ne!(frame.image, game.render(3600.5).image);
    }
}
