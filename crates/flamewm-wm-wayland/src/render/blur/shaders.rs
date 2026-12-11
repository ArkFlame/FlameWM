//! GLSL ES 1.00 fragment sources for the dual-Kawase downsample and upsample passes.
//!
//! Written from the published dual-Kawase formula, not from any vendor shader:
//! - downsample: centre tap weighted 4, plus four diagonal taps at +-`half_pixel` * offset,
//!   each weighted 1, normalised by 8.
//! - upsample: eight taps in a 1-2-1 pattern (four axis taps at distance 2 with weight 1,
//!   four diagonal taps at distance 1 with weight 2), normalised by 12.
//!
//! Interface: `tex` (sampler2D), `half_pixel` (vec2, 0.5 / level size), `offset` (float),
//! and the `v_coords` varying supplied by the renderer's default vertex stage.

/// Downsample fragment shader source (one tap per entry of `DOWNSAMPLE_TAP_WEIGHTS`).
pub const DOWNSAMPLE_FRAG: &str = "\
precision mediump float;
uniform sampler2D tex;
uniform vec2 half_pixel;
uniform float offset;
varying vec2 v_coords;
void main() {
    vec2 hp = half_pixel * offset;
    vec4 sum = texture2D(tex, v_coords) * 4.0;
    sum += texture2D(tex, v_coords - hp);
    sum += texture2D(tex, v_coords + hp);
    sum += texture2D(tex, v_coords + vec2(hp.x, -hp.y));
    sum += texture2D(tex, v_coords - vec2(hp.x, -hp.y));
    gl_FragColor = sum / 8.0;
}
";

/// Upsample fragment shader source (one tap per entry of `UPSAMPLE_TAP_WEIGHTS`).
pub const UPSAMPLE_FRAG: &str = "\
precision mediump float;
uniform sampler2D tex;
uniform vec2 half_pixel;
uniform float offset;
varying vec2 v_coords;
void main() {
    vec2 hp = half_pixel * offset;
    vec4 sum = texture2D(tex, v_coords + vec2(-hp.x * 2.0, 0.0));
    sum += texture2D(tex, v_coords + vec2(-hp.x, hp.y)) * 2.0;
    sum += texture2D(tex, v_coords + vec2(0.0, hp.y * 2.0));
    sum += texture2D(tex, v_coords + vec2(hp.x, hp.y)) * 2.0;
    sum += texture2D(tex, v_coords + vec2(hp.x * 2.0, 0.0));
    sum += texture2D(tex, v_coords + vec2(hp.x, -hp.y)) * 2.0;
    sum += texture2D(tex, v_coords + vec2(0.0, -hp.y * 2.0));
    sum += texture2D(tex, v_coords + vec2(-hp.x, -hp.y)) * 2.0;
    gl_FragColor = sum / 12.0;
}
";

/// Tap weights of `DOWNSAMPLE_FRAG`, in source order. Sum is the normalisation divisor.
pub const DOWNSAMPLE_TAP_WEIGHTS: [f32; 5] = [4.0, 1.0, 1.0, 1.0, 1.0];

/// Tap weights of `UPSAMPLE_FRAG`, in source order. Sum is the normalisation divisor.
pub const UPSAMPLE_TAP_WEIGHTS: [f32; 8] = [1.0, 2.0, 1.0, 2.0, 1.0, 2.0, 1.0, 2.0];

/// Uniform names both programs must declare.
pub const REQUIRED_UNIFORMS: [&str; 3] = ["tex", "half_pixel", "offset"];

#[cfg(test)]
mod tests {
    use super::*;

    fn count_taps(src: &str) -> usize {
        src.matches("texture2D(").count()
    }

    #[test]
    fn sources_are_non_empty_and_declare_uniforms() {
        for src in [DOWNSAMPLE_FRAG, UPSAMPLE_FRAG] {
            assert!(!src.is_empty());
            for name in REQUIRED_UNIFORMS {
                assert!(src.contains(name), "missing {name}");
            }
            assert!(src.contains("uniform sampler2D tex;"));
            assert!(src.contains("uniform vec2 half_pixel;"));
            assert!(src.contains("uniform float offset;"));
        }
    }

    #[test]
    fn sources_are_gles_1_00_fragment_shaders() {
        for src in [DOWNSAMPLE_FRAG, UPSAMPLE_FRAG] {
            assert!(src.contains("precision mediump float;"));
            assert!(src.contains("gl_FragColor"));
            assert!(!src.contains("#version"));
            assert!(!src.contains("out vec4"));
        }
    }

    #[test]
    fn tap_counts_match_weight_tables() {
        assert_eq!(count_taps(DOWNSAMPLE_FRAG), DOWNSAMPLE_TAP_WEIGHTS.len());
        assert_eq!(count_taps(UPSAMPLE_FRAG), UPSAMPLE_TAP_WEIGHTS.len());
    }

    #[test]
    fn weight_sums_match_normalisation_divisors() {
        let down: f32 = DOWNSAMPLE_TAP_WEIGHTS.iter().sum();
        let up: f32 = UPSAMPLE_TAP_WEIGHTS.iter().sum();
        assert_eq!(down, 8.0);
        assert_eq!(up, 12.0);
        assert!(DOWNSAMPLE_FRAG.contains("/ 8.0"));
        assert!(UPSAMPLE_FRAG.contains("/ 12.0"));
    }
}
