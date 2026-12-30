//! Process-wide admission. Count video sessions and aggregate render/encode work.
//! Copy routes consume neither codec slots nor pixel bandwidth.
use acheflow_media_api::workspace::Resolution;
use std::sync::{Mutex, OnceLock};

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Demand {
    encoders: u64,
    decoders: u64,
    pixels: u64,
}

impl Demand {
    pub fn render(size: &Resolution, fps: u32) -> Self {
        Self {
            pixels: u64::from(size.width) * u64::from(size.height) * u64::from(fps),
            ..Self::default()
        }
    }

    pub fn encode(size: &Resolution, fps: u32) -> Self {
        Self {
            encoders: 1,
            ..Self::render(size, fps)
        }
    }

    pub fn decode() -> Self {
        Self {
            decoders: 1,
            ..Self::default()
        }
    }

    pub fn transcode(&mut self, size: &Resolution, fps: u32) {
        self.decoders = 1;
        self.encoders += 1;
        self.pixels += Self::render(size, fps).pixels;
    }

    pub fn reserve(self) -> Result<Reservation<'static>, String> {
        static POOL: OnceLock<Pool> = OnceLock::new();
        fn limit(key: &str) -> u64 {
            match std::env::var(key) {
                Ok(value) => value.parse().unwrap_or(0),
                Err(std::env::VarError::NotPresent) => u64::MAX,
                Err(_) => 0,
            }
        }
        POOL.get_or_init(|| Pool {
            limit: Demand {
                encoders: limit("ACHEFLOW_MAX_VIDEO_ENCODERS"),
                decoders: limit("ACHEFLOW_MAX_VIDEO_DECODERS"),
                pixels: limit("ACHEFLOW_MAX_PIXELS_PER_SECOND"),
            },
            used: Mutex::default(),
        })
        .reserve(self)
    }
}

struct Pool {
    limit: Demand,
    used: Mutex<Demand>,
}

impl Pool {
    fn reserve(&self, demand: Demand) -> Result<Reservation<'_>, String> {
        let mut used = self.used.lock().unwrap();
        for (name, current, request, limit) in [
            (
                "video encoders",
                used.encoders,
                demand.encoders,
                self.limit.encoders,
            ),
            (
                "video decoders",
                used.decoders,
                demand.decoders,
                self.limit.decoders,
            ),
            (
                "render/encode pixels per second",
                used.pixels,
                demand.pixels,
                self.limit.pixels,
            ),
        ] {
            if request > limit - current {
                return Err(format!(
                    "conflict: {name}: {current} in use, {request} requested, limit {limit}"
                ));
            }
        }
        used.encoders += demand.encoders;
        used.decoders += demand.decoders;
        used.pixels += demand.pixels;
        Ok(Reservation { pool: self, demand })
    }
}

pub(crate) struct Reservation<'a> {
    pool: &'a Pool,
    demand: Demand,
}
impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut used = self.pool.used.lock().unwrap();
        used.encoders -= self.demand.encoders;
        used.decoders -= self.demand.decoders;
        used.pixels -= self.demand.pixels;
    }
}

#[test]
fn copy_and_render_survive_codec_conflicts() {
    let size = Resolution {
        width: 320,
        height: 240,
    };
    let pool = Pool {
        limit: Demand {
            encoders: 1,
            decoders: 1,
            pixels: 320 * 240 * 60,
        },
        used: Mutex::default(),
    };
    let render = pool.reserve(Demand::render(&size, 30)).unwrap();
    let mut relay = Demand::default();
    relay.transcode(&size, 30);
    let route = pool.reserve(relay).unwrap();
    let _copy = pool.reserve(Demand::default()).unwrap();
    for (request, name) in [
        (Demand::decode(), "decoders"),
        (Demand::encode(&size, 30), "encoders"),
        (Demand::render(&size, 1), "pixels"),
    ] {
        assert!(pool.reserve(request).err().unwrap().contains(name));
    }
    drop(route);
    let _output = pool.reserve(Demand::encode(&size, 30)).unwrap();
    assert!(pool.reserve(Demand::render(&size, 1)).is_err());
    drop(render);
    let _replacement = pool.reserve(relay).err().unwrap();
    assert!(pool.reserve(Demand::render(&size, 30)).is_ok());
}
