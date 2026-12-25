//! Parameter objects a video producer offers and publishes on its stream.
//!
//! Two shapes matter for `ScreenCast`:
//! - `EnumFormat`: the formats the producer can emit. A consumer picks one by fixating it.
//!   Modifiers are offered as a choice so the consumer can select a DRM modifier for dmabuf.
//! - `Buffers`: after the format is fixed, the producer states buffer count, plane count and
//!   which memory types it accepts (`1 << SPA_DATA_*` mask), so the consumer can allocate.

use crate::pod::{CHOICE_ENUM, CHOICE_FLAGS, CHOICE_RANGE, Pod, PodBuilder};

/// `SPA_PARAM_EnumFormat`, `SPA_PARAM_Format`, `SPA_PARAM_Buffers` ids.
pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub const SPA_PARAM_FORMAT: u32 = 4;
pub const SPA_PARAM_BUFFERS: u32 = 5;

/// Object types for the format and buffers parameter objects.
pub const OBJECT_FORMAT: u32 = 0x40003;
pub const OBJECT_PARAM_BUFFERS: u32 = 0x40004;

/// Format property keys.
pub const FORMAT_MEDIA_TYPE: u32 = 0x1;
pub const FORMAT_MEDIA_SUBTYPE: u32 = 0x2;
pub const FORMAT_VIDEO_FORMAT: u32 = 0x20001;
pub const FORMAT_VIDEO_MODIFIER: u32 = 0x20002;
pub const FORMAT_VIDEO_SIZE: u32 = 0x20003;
/// `SPA_FORMAT_VIDEO_framerate` and `SPA_FORMAT_VIDEO_maxFramerate` (Fraction values).
pub const FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
pub const FORMAT_VIDEO_MAX_FRAMERATE: u32 = 0x20005;

/// Frame rate offered as the default, and the cap when the output refresh is unknown.
pub const DEFAULT_FRAMERATE: u32 = 60;

/// `SPA_MEDIA_TYPE_video` and `SPA_MEDIA_SUBTYPE_raw`.
pub const MEDIA_TYPE_VIDEO: u32 = 2;
pub const MEDIA_SUBTYPE_RAW: u32 = 1;

/// Property flag: the consumer may not fixate this property on its own.
pub const PROP_DONT_FIXATE: u32 = 1 << 4;

/// `SPA_VIDEO_FORMAT_*` values for the formats a screen producer emits.
pub const VIDEO_FORMAT_RGBX: u32 = 7;
pub const VIDEO_FORMAT_BGRX: u32 = 8;
pub const VIDEO_FORMAT_XRGB: u32 = 9;
pub const VIDEO_FORMAT_XBGR: u32 = 10;
pub const VIDEO_FORMAT_RGBA: u32 = 11;
pub const VIDEO_FORMAT_BGRA: u32 = 12;

/// Buffer property keys (`SPA_PARAM_BUFFERS_*`).
pub const BUFFERS_BUFFERS: u32 = 1;
pub const BUFFERS_BLOCKS: u32 = 2;
pub const BUFFERS_DATA_TYPE: u32 = 6;

/// `SPA_DATA_*` memory types a buffer can use.
pub const DATA_MEMFD: u32 = 2;
pub const DATA_DMABUF: u32 = 3;

/// Video size as default plus inclusive range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeRange {
    pub default: (u32, u32),
    pub min: (u32, u32),
    pub max: (u32, u32),
}

/// Inputs for an `EnumFormat` object. `modifiers` is empty for MemFd-only offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoEnumFormat {
    pub format: u32,
    pub modifiers: Vec<u64>,
    pub size: SizeRange,
    /// Highest frame rate offered, in whole fps (the output refresh). 0 means unknown and
    /// offers `DEFAULT_FRAMERATE`.
    pub max_framerate: u32,
}

/// Encodes the `EnumFormat` object as a single pod.
#[must_use]
pub fn video_enum_format(spec: &VideoEnumFormat) -> Vec<u8> {
    // Fraction values are i32 on the wire; clamp so a huge refresh cannot wrap negative.
    let max_fps = match spec.max_framerate {
        0 => DEFAULT_FRAMERATE,
        n => n.min(i32::MAX as u32),
    };
    let default_fps = DEFAULT_FRAMERATE.min(max_fps);
    let mut b = PodBuilder::new();
    b.object(OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |o| {
        o.property(FORMAT_MEDIA_TYPE, 0, |v| v.id(MEDIA_TYPE_VIDEO));
        o.property(FORMAT_MEDIA_SUBTYPE, 0, |v| v.id(MEDIA_SUBTYPE_RAW));
        o.property(FORMAT_VIDEO_FORMAT, 0, |v| {
            v.choice_id(CHOICE_ENUM, spec.format, &[spec.format]);
        });
        if let Some((&first, _)) = spec.modifiers.split_first() {
            // The enum lists the default first, then every alternative (including the default).
            let as_i64: Vec<i64> = spec.modifiers.iter().map(|&m| m as i64).collect();
            o.property(FORMAT_VIDEO_MODIFIER, PROP_DONT_FIXATE, |v| {
                v.choice_long(CHOICE_ENUM, 0, first as i64, &as_i64);
            });
        }
        o.property(FORMAT_VIDEO_SIZE, 0, |v| {
            v.choice_rectangle(
                CHOICE_RANGE,
                spec.size.default,
                &[spec.size.min, spec.size.max],
            );
        });
        // A range from 0 (variable) up to the output refresh, defaulting to 60 fps. 0/1 is
        // the portal convention for "frames when the screen changes", so it stays legal.
        o.property(FORMAT_VIDEO_FRAMERATE, 0, |v| {
            v.choice_fraction(
                CHOICE_RANGE,
                (default_fps as i32, 1),
                &[(0, 1), (max_fps as i32, 1)],
            );
        });
    });
    b.finish()
}

/// The frame rate a consumer fixated in its `Format` object, in whole fps rounded to nearest.
/// Reads `framerate`; a 0 or absent value (variable rate) falls back to `maxFramerate`. A range
/// or choice counts as its default (first value). `None` when no positive rate was sent, which
/// the caller reports as 0 and the pacer treats as the 60 fps default.
#[must_use]
pub fn negotiated_fps(format: &Pod) -> Option<u32> {
    let Pod::Object { properties, .. } = format else {
        return None;
    };
    let rate = |key: u32| {
        properties
            .iter()
            .find(|p| p.key == key)
            .and_then(|p| fraction_fps(&p.value))
    };
    rate(FORMAT_VIDEO_FRAMERATE).or_else(|| rate(FORMAT_VIDEO_MAX_FRAMERATE))
}

fn fraction_fps(value: &Pod) -> Option<u32> {
    let first = match value {
        Pod::Choice { values, .. } => values.first()?,
        other => other,
    };
    let Pod::Fraction(num, denom) = *first else {
        return None;
    };
    if num <= 0 || denom <= 0 {
        return None;
    }
    let (num, denom) = (u64::from(num as u32), u64::from(denom as u32));
    let fps = (2 * num + denom) / (2 * denom);
    u32::try_from(fps).ok().filter(|&f| f > 0)
}

/// Encodes the `Buffers` parameter object. `data_types` is a list of `DATA_*` ids; they
/// are combined into one flags mask as the consumer expects.
#[must_use]
pub fn buffers_param(count: i32, blocks: i32, data_types: &[u32]) -> Vec<u8> {
    // Shift only ids that fit the 32-bit flag mask: a malformed or future id past bit 31 would
    // otherwise overflow the shift and panic a producer that only relays consumer data.
    let mask = data_types
        .iter()
        .filter_map(|&t| 1i32.checked_shl(t))
        .fold(0i32, |acc, bit| acc | bit);
    let mut b = PodBuilder::new();
    b.object(OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS, |o| {
        o.property(BUFFERS_BUFFERS, 0, |v| v.int(count));
        o.property(BUFFERS_BLOCKS, 0, |v| v.int(blocks));
        o.property(BUFFERS_DATA_TYPE, 0, |v| {
            v.choice_int(CHOICE_FLAGS, 0, mask, &[]);
        });
    });
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pod::{Pod, parse};

    fn sample() -> VideoEnumFormat {
        VideoEnumFormat {
            format: VIDEO_FORMAT_BGRX,
            modifiers: vec![0, 0x0100_0000_0000_0001],
            size: SizeRange {
                default: (1920, 1080),
                min: (1, 1),
                max: (16384, 16384),
            },
            max_framerate: 144,
        }
    }

    fn props(bytes: &[u8]) -> (u32, u32, Vec<(u32, u32, Pod)>) {
        match parse(bytes).expect("parse").0 {
            Pod::Object {
                object_type,
                object_id,
                properties,
            } => (
                object_type,
                object_id,
                properties
                    .into_iter()
                    .map(|p| (p.key, p.flags, p.value))
                    .collect(),
            ),
            other => panic!("expected object, got {other:?}"),
        }
    }

    #[test]
    fn enum_format_has_format_modifier_and_size_in_order() {
        let (ty, id, p) = props(&video_enum_format(&sample()));
        assert_eq!((ty, id), (OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT));
        let keys: Vec<u32> = p.iter().map(|x| x.0).collect();
        assert_eq!(
            keys,
            vec![
                FORMAT_MEDIA_TYPE,
                FORMAT_MEDIA_SUBTYPE,
                FORMAT_VIDEO_FORMAT,
                FORMAT_VIDEO_MODIFIER,
                FORMAT_VIDEO_SIZE,
                FORMAT_VIDEO_FRAMERATE,
            ]
        );
        assert_eq!(p[0].2, Pod::Id(MEDIA_TYPE_VIDEO));
        assert_eq!(p[1].2, Pod::Id(MEDIA_SUBTYPE_RAW));
        assert_eq!(
            p[2].2,
            Pod::Choice {
                kind: CHOICE_ENUM,
                flags: 0,
                values: vec![Pod::Id(VIDEO_FORMAT_BGRX), Pod::Id(VIDEO_FORMAT_BGRX)],
            }
        );
    }

    #[test]
    fn modifier_choice_defaults_to_first_and_is_not_fixated() {
        let (_, _, p) = props(&video_enum_format(&sample()));
        let (_, flags, value) = &p[3];
        assert_eq!(*flags, PROP_DONT_FIXATE);
        assert_eq!(
            *value,
            Pod::Choice {
                kind: CHOICE_ENUM,
                flags: 0,
                values: vec![Pod::Long(0), Pod::Long(0), Pod::Long(0x0100_0000_0000_0001),],
            }
        );
    }

    #[test]
    fn memfd_only_offer_omits_modifier_property() {
        let mut spec = sample();
        spec.modifiers.clear();
        let (_, _, p) = props(&video_enum_format(&spec));
        assert!(p.iter().all(|x| x.0 != FORMAT_VIDEO_MODIFIER));
        assert_eq!(p.len(), 5);
    }

    #[test]
    fn framerate_offer_is_60_default_up_to_output_refresh() {
        let (_, _, p) = props(&video_enum_format(&sample()));
        let (_, flags, value) = p.last().expect("framerate property");
        assert_eq!(*flags, 0);
        assert_eq!(
            *value,
            Pod::Choice {
                kind: CHOICE_RANGE,
                flags: 0,
                values: vec![
                    Pod::Fraction(60, 1),
                    Pod::Fraction(0, 1),
                    Pod::Fraction(144, 1)
                ],
            }
        );
    }

    #[test]
    fn unknown_refresh_offers_default_60_as_the_cap() {
        let mut spec = sample();
        spec.max_framerate = 0;
        let (_, _, p) = props(&video_enum_format(&spec));
        let (_, _, value) = p.last().expect("framerate property");
        assert_eq!(
            *value,
            Pod::Choice {
                kind: CHOICE_RANGE,
                flags: 0,
                values: vec![
                    Pod::Fraction(60, 1),
                    Pod::Fraction(0, 1),
                    Pod::Fraction(60, 1)
                ],
            }
        );
    }

    fn format_object(framerate: Option<(i32, i32)>, max: Option<(i32, i32)>) -> Pod {
        let mut b = PodBuilder::new();
        b.object(OBJECT_FORMAT, SPA_PARAM_FORMAT, |o| {
            if let Some((n, d)) = framerate {
                o.property(FORMAT_VIDEO_FRAMERATE, 0, |v| v.fraction(n, d));
            }
            if let Some((n, d)) = max {
                o.property(FORMAT_VIDEO_MAX_FRAMERATE, 0, |v| v.fraction(n, d));
            }
        });
        parse(&b.finish()).expect("parse").0
    }

    #[test]
    fn negotiated_framerate_rounds_to_nearest_whole_fps() {
        assert_eq!(
            negotiated_fps(&format_object(Some((30000, 1001)), None)),
            Some(30)
        );
        assert_eq!(
            negotiated_fps(&format_object(Some((60000, 1001)), None)),
            Some(60)
        );
        assert_eq!(
            negotiated_fps(&format_object(Some((30, 1)), None)),
            Some(30)
        );
    }

    #[test]
    fn huge_refresh_is_clamped_to_positive_i32() {
        let mut spec = sample();
        spec.max_framerate = u32::MAX;
        let (_, _, p) = props(&video_enum_format(&spec));
        let (_, _, value) = p.last().expect("framerate property");
        assert_eq!(
            *value,
            Pod::Choice {
                kind: CHOICE_RANGE,
                flags: 0,
                values: vec![
                    Pod::Fraction(60, 1),
                    Pod::Fraction(0, 1),
                    Pod::Fraction(i32::MAX, 1)
                ],
            }
        );
    }

    #[test]
    fn variable_framerate_falls_back_to_max_framerate() {
        let fmt = format_object(Some((0, 1)), Some((144, 1)));
        assert_eq!(negotiated_fps(&fmt), Some(144));
    }

    #[test]
    fn absent_or_unusable_rate_is_none() {
        assert_eq!(negotiated_fps(&format_object(None, None)), None);
        assert_eq!(negotiated_fps(&format_object(Some((0, 1)), None)), None);
        assert_eq!(negotiated_fps(&format_object(Some((30, 0)), None)), None);
        assert_eq!(negotiated_fps(&Pod::Int(1)), None);
    }

    #[test]
    fn size_is_default_then_min_then_max() {
        let (_, _, p) = props(&video_enum_format(&sample()));
        let (_, _, value) = &p[4];
        assert_eq!(
            *value,
            Pod::Choice {
                kind: CHOICE_RANGE,
                flags: 0,
                values: vec![
                    Pod::Rectangle(1920, 1080),
                    Pod::Rectangle(1, 1),
                    Pod::Rectangle(16384, 16384),
                ],
            }
        );
    }

    #[test]
    fn buffers_param_ignores_data_types_outside_the_mask_width() {
        // A consumer-supplied id past bit 31 must not overflow the shift and panic the producer.
        let (ty, id, p) = props(&buffers_param(4, 1, &[DATA_MEMFD, 32, u32::MAX]));
        assert_eq!((ty, id), (OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS));
        assert_eq!(
            p[2].2,
            Pod::Choice {
                kind: CHOICE_FLAGS,
                flags: 0,
                values: vec![Pod::Int(1 << DATA_MEMFD)],
            }
        );
    }

    #[test]
    fn buffers_param_combines_data_types_into_mask() {
        let (ty, id, p) = props(&buffers_param(4, 1, &[DATA_MEMFD, DATA_DMABUF]));
        assert_eq!((ty, id), (OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS));
        assert_eq!(p[0], (BUFFERS_BUFFERS, 0, Pod::Int(4)));
        assert_eq!(p[1], (BUFFERS_BLOCKS, 0, Pod::Int(1)));
        assert_eq!(
            p[2].2,
            Pod::Choice {
                kind: CHOICE_FLAGS,
                flags: 0,
                values: vec![Pod::Int((1 << DATA_MEMFD) | (1 << DATA_DMABUF))],
            }
        );
    }
}
