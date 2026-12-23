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
                // A Threshold directory is a fixed raster with a tolerance band.
                // Treating the whole band as distance 0 let a smaller directory
                // in the band beat the next directory at or above the request,
                // so a 17 px icon picked 16 px and was upscaled (blurry) instead
                // of downscaling a 22 px source. Keep the prefer-at-least order
                // used by Fixed; the band still documents the directory's
                // intended tolerance, not permission to upscale.
                prefer_at_least(req, nominal)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{IconDir, IconDirType};

    fn dir(size: u32, scale: u32, dir_type: IconDirType) -> IconDir {
        IconDir {
            size,
            scale,
            dir_type,
            min_size: size,
            max_size: size,
            threshold: 2,
        }
    }

    #[test]
    fn fixed_dirs_prefer_the_smallest_size_at_or_above_the_request() {
        let small = dir(16, 1, IconDirType::Fixed);
        let next = dir(22, 1, IconDirType::Fixed);
        let large = dir(32, 1, IconDirType::Fixed);
        // 17 px: 22 px is the smallest source that can be downscaled sharply.
        assert!(next.distance(17) < small.distance(17));
        assert!(next.distance(17) < large.distance(17));
        // 24 px: 32 is the nearest source at or above, 22 is below.
        assert!(large.distance(24) < next.distance(24));
        // Exact size wins outright.
        assert_eq!(next.distance(22), 0);
    }

    #[test]
    fn threshold_dirs_do_not_upscale_an_in_band_smaller_source() {
        // Breeze-style 22 px Threshold directory vs 32 px Fixed directory.
        let small = dir(22, 1, IconDirType::Threshold);
        let next = dir(32, 1, IconDirType::Threshold);
        assert!(next.distance(24) < small.distance(24));
        assert!(next.distance(17) < dir(16, 1, IconDirType::Threshold).distance(17));
        // Only below-request directories: the largest source wins so the
        // upscale factor is as small as possible.
        let below_small = dir(16, 1, IconDirType::Threshold);
        let below_large = dir(22, 1, IconDirType::Threshold);
        assert!(below_large.distance(24) < below_small.distance(24));
    }

    #[test]
    fn scaled_dirs_compare_against_their_physical_nominal_size() {
        let hidpi = dir(22, 2, IconDirType::Threshold);
        assert_eq!(hidpi.distance(44), 0);
        assert!(hidpi.distance(48) < dir(16, 2, IconDirType::Threshold).distance(48));
    }

    #[test]
    fn scalable_dirs_cover_their_range_and_rank_outside_it() {
        let scalable = IconDir {
            size: 48,
            scale: 1,
            dir_type: IconDirType::Scalable,
            min_size: 16,
            max_size: 512,
            threshold: 0,
        };
        assert_eq!(scalable.distance(17), 0);
        assert_eq!(scalable.distance(256), 0);
        assert!(scalable.distance(8) > 0);
        assert!(scalable.distance(600) > 0);
    }
}
