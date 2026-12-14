//! Icon theme directory metadata from index.theme Directory sections.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconDirType {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconDir {
    pub size: u32,
    pub scale: u32,
    pub dir_type: IconDirType,
    pub min_size: u32,
    pub max_size: u32,
    pub threshold: u32,
}

impl Default for IconDir {
    fn default() -> Self {
        Self {
            size: 0,
            scale: 1,
            dir_type: IconDirType::Threshold,
            min_size: 0,
            max_size: 0,
            threshold: 2,
        }
    }
}

/// Ordering key preferring the smallest directory at or above `req` over
/// every directory below it: a source at least the requested size is area
/// downscaled to the exact raster (sharp), while a smaller source must be
/// upscaled (blurry). Within the below tier the largest directory wins, so
/// the shortfall is as small as possible. 0 is exact.
fn prefer_at_least(req: u64, nominal: u64) -> u64 {
    const BELOW_REQ: u64 = 1 << 32;
    if nominal >= req {
        nominal - req
    } else {
        BELOW_REQ.saturating_add(req - nominal)
    }
}

impl IconDir {
    /// Distance from `requested` to this directory. Lower is better; 0 is exact.
    /// Raster directories prefer the smallest size at or above the request
    /// (see `prefer_at_least`); a scalable directory covering the request
    /// renders at exactly that size and keeps distance 0.
    #[must_use]
    pub fn distance(&self, requested: u32) -> u64 {
        let req = u64::from(requested);
        let nominal = u64::from(self.size) * u64::from(self.scale.max(1));
        match self.dir_type {
            IconDirType::Fixed => prefer_at_least(req, nominal),
            IconDirType::Scalable => {
                let (mut lo, mut hi) = (u64::from(self.min_size), u64::from(self.max_size));
                if lo == 0 && hi == 0 {
                    return prefer_at_least(req, nominal);
                }
                if lo > hi {
                    std::mem::swap(&mut lo, &mut hi);
                }
                if req < lo {
                    lo - req
                } else {
                    req.saturating_sub(hi)
                }
            }
            IconDirType::Threshold => {
                // Freedesktop spec: within +/-Threshold (scaled to physical
                // pixels) of the nominal size the distance is 0 (exact).
                // Outside the band, keep the prefer-at-least tiers above and
                // charge only the excess beyond the band.
                let band = u64::from(self.threshold) * u64::from(self.scale.max(1));
                if nominal.abs_diff(req) <= band {
                    0
                } else {
                    prefer_at_least(req, nominal).saturating_sub(band)
                }
            }
        }
    }
}
