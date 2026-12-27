//! Pure DRM identity helpers: `dev_t` split/join and matching a DRM node to a Vulkan device.
//! No FFI here, so this module is fully testable on the host.

use crate::PhysicalDeviceInfo;

/// Splits a Linux `dev_t` (the `st_rdev` of a DRM node) into `(major, minor)`.
///
/// Uses the glibc `gnu_dev_major` / `gnu_dev_minor` layout: the high 32 bits carry the upper
/// major and minor bits, so nodes with minors above 255 (common on multi-GPU systems) decode.
#[must_use]
pub fn split_dev_t(dev: u64) -> (u32, u32) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major as u32, minor as u32)
}

/// Inverse of [`split_dev_t`] (`gnu_dev_makedev`).
#[must_use]
pub fn make_dev_t(major: u32, minor: u32) -> u64 {
    let (ma, mi) = (u64::from(major), u64::from(minor));
    ((ma & 0xffff_f000) << 32) | ((ma & 0xfff) << 8) | ((mi & 0xffff_ff00) << 12) | (mi & 0xff)
}

/// Returns the index of the first physical device whose primary or render DRM node is the node
/// `st_rdev` names. Either node kind matches, as in wlroots `vulkan_find_drm_phdev`.
///
/// Returns `None` when no device claims the node. wlroots then searches for a sibling render
/// device on the same platform bus; this crate does not, so the caller must treat `None` as a
/// probe failure and fall back, not guess.
#[must_use]
pub fn match_drm_node(devices: &[PhysicalDeviceInfo<'_>], st_rdev: u64) -> Option<usize> {
    let target = split_dev_t(st_rdev);
    devices.iter().position(|device| {
        device
            .drm
            .as_ref()
            .is_some_and(|ids| ids.primary == Some(target) || ids.render == Some(target))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceType, DrmIds};
    use std::marker::PhantomData;

    fn device(index: usize, drm: Option<DrmIds>) -> PhysicalDeviceInfo<'static> {
        PhysicalDeviceInfo {
            index,
            name: format!("gpu{index}"),
            vendor_id: 0,
            device_id: 0,
            device_type: DeviceType::Discrete,
            api_version: 0,
            driver_name: None,
            extensions: Vec::new(),
            has_graphics_queue: true,
            drm,
            handle: std::ptr::null_mut(),
            _instance: PhantomData,
        }
    }

    #[test]
    fn render_node_128_decodes_to_226_128() {
        // /dev/dri/renderD128 on a typical single-GPU Linux box: major 226, minor 128.
        assert_eq!(split_dev_t(make_dev_t(226, 128)), (226, 128));
        assert_eq!(make_dev_t(226, 128), (226 << 8) | 128);
    }

    #[test]
    fn large_minors_and_majors_round_trip() {
        for &(major, minor) in &[
            (0, 0),
            (226, 300),
            (4096, 1),
            (1 << 20, 1 << 20),
            (226, 0xffff),
        ] {
            assert_eq!(
                split_dev_t(make_dev_t(major, minor)),
                (major, minor),
                "{major}:{minor}"
            );
        }
    }

    #[test]
    fn high_bits_are_used_when_minor_exceeds_255() {
        // minor 300 = 0x12c: low byte 0x2c stays in bits 0..8, the rest moves to bit 20 and up.
        let dev = make_dev_t(226, 300);
        assert_eq!(dev & 0xff, 0x2c);
        assert_eq!((dev >> 20) & 0xffff_ffff, 1);
    }

    #[test]
    fn match_prefers_first_claiming_device_and_accepts_either_node() {
        let card_node = make_dev_t(226, 1);
        let render_node = make_dev_t(226, 128);
        let devices = vec![
            device(0, None),
            device(
                1,
                Some(DrmIds {
                    primary: Some((226, 1)),
                    render: Some((226, 128)),
                }),
            ),
            device(
                2,
                Some(DrmIds {
                    primary: Some((226, 2)),
                    render: Some((226, 129)),
                }),
            ),
        ];
        assert_eq!(match_drm_node(&devices, card_node), Some(1));
        assert_eq!(match_drm_node(&devices, render_node), Some(1));
        assert_eq!(match_drm_node(&devices, make_dev_t(226, 129)), Some(2));
    }

    #[test]
    fn unclaimed_node_is_none_not_a_guess() {
        let devices = vec![device(
            0,
            Some(DrmIds {
                primary: None,
                render: Some((226, 128)),
            }),
        )];
        assert_eq!(match_drm_node(&devices, make_dev_t(226, 129)), None);
        assert_eq!(match_drm_node(&[], make_dev_t(226, 128)), None);
    }
}
