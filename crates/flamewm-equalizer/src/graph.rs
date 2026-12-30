//! `PipeWire` `filter-chain` arguments that realise the equalizer.
//!
//! The graph is qmmp's two-pass structure, instantiated per channel by the filter-chain module:
//!
//! ```text
//! pre (preamp) -+-> 10 band biquads --> G1 (sum of gain * band)      stage 1
//!               |                        |
//!               |                        +-> 10 band biquads --> sum with G1   stage 2
//!               +-> 0.25 * pre  ---------------------------------> final sum
//!                                                                  -> clamp(-1, 1)
//! ```
//!
//! `pre` and the clamp are the builtin `mixer` and `clamp` nodes; each band is a builtin `bq_raw`
//! node with the coefficients from [`crate::dsp`]. A builtin mixer takes at most eight inputs, so
//! wide sums are chained.

use std::fmt::Write;

use crate::dsp::{BAND_COUNT, BAND_FREQUENCIES_HZ, DRY_GAIN, band_biquad, band_gain, preamp_gain};

/// Node name of the playback side's sink that applications select.
pub const SINK_NODE_NAME: &str = "flamewm_equalizer";

/// Largest number of inputs one builtin mixer takes.
const MIXER_INPUTS: usize = 8;

/// Why a graph could not be generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    /// The target node name contains characters that would break the SPA JSON.
    InvalidTarget(String),
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidTarget(name) => write!(f, "invalid playback target node name: {name:?}"),
        }
    }
}

impl std::error::Error for GraphError {}

/// Arguments for `pw-cli load-module libpipewire-module-filter-chain <args>`.
///
/// `target` is the `PipeWire` node name of the real output the filtered audio should reach. The
/// playback stream is pinned to it: following the default sink would loop back into this sink.
pub fn filter_chain_args(
    bands: &[i8; BAND_COUNT],
    preamp_db: i8,
    rate: f64,
    target: &str,
) -> Result<String, GraphError> {
    if !valid_node_name(target) {
        return Err(GraphError::InvalidTarget(target.to_owned()));
    }
    Ok(build(bands, preamp_db, rate, false).to_args(target))
}

/// The SPA `Props` that move a running chain to another curve: every mixer gain of the graph. The
/// graph's shape and coefficients do not depend on the curve, so no reload is needed.
#[must_use]
pub fn filter_chain_params(bands: &[i8; BAND_COUNT], preamp_db: i8, rate: f64) -> String {
    format!(
        "{{ params = [ {} ] }}",
        // Every slider step lands here: skip the node, link and coefficient text.
        build(bands, preamp_db, rate, true).controls.join(" ")
    )
}

fn build(bands: &[i8; BAND_COUNT], preamp_db: i8, rate: f64, controls_only: bool) -> Graph {
    let mut graph = Graph {
        controls_only,
        ..Graph::default()
    };
    graph.mixer("pre", &[(None, preamp_gain(preamp_db))]);
    graph.set_input("pre:In 1");

    let band_gains: Vec<f64> = bands.iter().map(|&db| band_gain(db)).collect();

    // Stage 1: G1 = sum of gain_i * band_i(pre).
    let stage1_bands = graph.bank("s1", "pre", rate, &band_gains);
    let g1 = graph.sum(
        "s1_sum",
        &stage1_bands
            .iter()
            .map(|(n, g)| (n.clone(), *g))
            .collect::<Vec<_>>(),
    );

    // Stage 2: G1 + sum of gain_i * band_i(G1).
    let stage2_bands = graph.bank("s2", &g1, rate, &band_gains);
    let mut stage2_sources = vec![(g1.clone(), 1.0)];
    stage2_sources.extend(stage2_bands.iter().map(|(n, g)| (n.clone(), *g)));
    let stage2 = graph.sum("s2_sum", &stage2_sources);

    // Dry path: 0.25 * pre, added at the end as qmmp does. A flat curve passes through at unity,
    // so an enabled equalizer with untouched sliders does not change the level.
    let flat = preamp_db == 0 && bands.iter().all(|&db| db == 0);
    let dry = if flat { 1.0 } else { DRY_GAIN };
    let total = graph.sum("out", &[(stage2, 1.0), ("pre".to_owned(), dry)]);
    graph.nodes.push(
        "{ type = builtin name = clamp label = clamp control = { \"Min\" = -1.0 \"Max\" = 1.0 } }"
            .to_owned(),
    );
    graph.links.push(format!(
        "{{ output = \"{total}:Out\" input = \"clamp:In\" }}"
    ));
    graph.set_output("clamp:Out");
    graph
}

/// Builds the graph's nodes and links.
#[derive(Default)]
struct Graph {
    nodes: Vec<String>,
    links: Vec<String>,
    /// `"node:Gain N" value` for every mixer input, in `Props.params` form.
    controls: Vec<String>,
    input: String,
    output: String,
    /// Fill only `controls`; `nodes` and `links` are not meaningful.
    controls_only: bool,
}

/// Sample rates that get coefficients: the graph rate plus the common rates. `PipeWire` selects the
/// entry closest to the running graph rate, so the requested rate always comes first.
fn coefficient_rates(rate: f64) -> Vec<f64> {
    let mut rates = vec![rate];
    rates.extend(
        [44_100.0, 48_000.0, 96_000.0]
            .into_iter()
            .filter(|r| (r - rate).abs() > 0.5),
    );
    rates
}

impl Graph {
    fn set_input(&mut self, port: &str) {
        port.clone_into(&mut self.input);
    }

    fn set_output(&mut self, port: &str) {
        port.clone_into(&mut self.output);
    }

    /// A builtin mixer named `name` with one input per `(source, gain)`. `None` source means the
    /// input is left for the caller to link.
    fn mixer(&mut self, name: &str, inputs: &[(Option<String>, f64)]) {
        for (index, (_, gain)) in inputs.iter().enumerate() {
            self.controls
                .push(format!("\"{name}:Gain {}\" {gain:.12}", index + 1));
        }
        if self.controls_only {
            return;
        }
        let mut controls = String::new();
        for (index, (_, gain)) in inputs.iter().enumerate() {
            let _ = write!(controls, " \"Gain {}\" = {gain:.12}", index + 1);
        }
        self.nodes.push(format!(
            "{{ type = builtin name = {name} label = mixer control = {{{controls} }} }}"
        ));
        for (index, (source, _)) in inputs.iter().enumerate() {
            if let Some(source) = source {
                self.links.push(format!(
                    "{{ output = \"{source}:Out\" input = \"{name}:In {}\" }}",
                    index + 1
                ));
            }
        }
    }

    /// Band-pass biquads fed from `source`, one per band. Returns each band's node name and gain.
    fn bank(&mut self, prefix: &str, source: &str, rate: f64, gains: &[f64]) -> Vec<(String, f64)> {
        let mut out = Vec::with_capacity(BAND_COUNT);
        for (index, (&f0, &gain)) in BAND_FREQUENCIES_HZ.iter().zip(gains).enumerate() {
            let name = format!("{prefix}_b{index}");
            if self.controls_only {
                out.push((name, gain));
                continue;
            }
            // bq_raw takes one named coefficient set per sample rate; PipeWire uses the closest.
            let sets: Vec<String> = coefficient_rates(rate)
                .into_iter()
                .map(|sample_rate| {
                    let b = band_biquad(f0, sample_rate);
                    format!(
                        "{{ rate = {sample_rate:.0}, b0 = {:.12}, b1 = {:.12}, b2 = {:.12}, a0 = 1.0, a1 = {:.12}, a2 = {:.12} }}",
                        b.b0, b.b1, b.b2, b.a1, b.a2
                    )
                })
                .collect();
            self.nodes.push(format!(
                "{{ type = builtin name = {name} label = bq_raw config = {{ coefficients = [ {} ] }} }}",
                sets.join(", ")
            ));
            self.links.push(format!(
                "{{ output = \"{source}:Out\" input = \"{name}:In\" }}"
            ));
            out.push((name, gain));
        }
        out
    }

    /// Sums `sources` (node name, gain) with chained mixers. Returns the final mixer's name.
    fn sum(&mut self, name: &str, sources: &[(String, f64)]) -> String {
        let mut previous: Option<String> = None;
        let mut rest = sources;
        let mut index = 0;
        while !rest.is_empty() {
            let capacity = if previous.is_some() {
                MIXER_INPUTS - 1
            } else {
                MIXER_INPUTS
            };
            let take = rest.len().min(capacity);
            let (chunk, tail) = rest.split_at(take);
            let mixer_name = format!("{name}_{index}");
            let mut inputs: Vec<(Option<String>, f64)> = Vec::with_capacity(MIXER_INPUTS);
            if let Some(prev) = &previous {
                inputs.push((Some(prev.clone()), 1.0));
            }
            inputs.extend(chunk.iter().map(|(n, g)| (Some(n.clone()), *g)));
            self.mixer(&mixer_name, &inputs);
            previous = Some(mixer_name);
            rest = tail;
            index += 1;
        }
        previous.unwrap_or_default()
    }

    fn to_args(&self, target: &str) -> String {
        format!(
            "{{ node.description = \"FlameWM Equalizer\" media.name = \"FlameWM Equalizer\" \
             filter.graph = {{ nodes = [ {} ] links = [ {} ] inputs = [ \"{}\" ] outputs = [ \"{}\" ] }} \
             audio.channels = 2 audio.position = [ FL FR ] \
             capture.props = {{ node.name = \"{SINK_NODE_NAME}\" media.class = Audio/Sink }} \
             playback.props = {{ node.name = \"{SINK_NODE_NAME}.output\" node.passive = true node.dont-fallback = true node.linger = true target.object = \"{target}\" }} }}",
            self.nodes.join(" "),
            self.links.join(" "),
            self.input,
            self.output,
        )
    }
}

/// `PipeWire` node names: ASCII letters, digits and `._-`, non-empty, bounded length.
#[must_use]
pub fn valid_node_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names declared by `name = X` (nodes) and the endpoints of `output = "X:Out"` /
    /// `input = "X:In..."` links, extracted from the generated text.
    fn declared_and_referenced(args: &str) -> (Vec<String>, Vec<String>) {
        let mut declared = Vec::new();
        let mut referenced = Vec::new();
        let mut words = args.split_whitespace().peekable();
        while let Some(word) = words.next() {
            if word == "name" && words.peek() == Some(&"=") {
                words.next();
                if let Some(name) = words.next() {
                    declared.push(name.to_owned());
                }
            }
            if word == "output" || word == "input" {
                // `output = "node:Port"` / `input = "node:Port"` ; the port may contain a space.
                if words.peek() == Some(&"=") {
                    words.next();
                    if let Some(quoted) = words.next() {
                        let endpoint = quoted.trim_matches('"');
                        let node = endpoint.split(':').next().unwrap_or_default();
                        referenced.push(node.to_owned());
                    }
                }
            }
        }
        (declared, referenced)
    }

    #[test]
    fn braces_balance_in_every_node_and_link() {
        let args = filter_chain_args(&[5; BAND_COUNT], -3, 48_000.0, "x").unwrap();
        let open = args.matches('{').count();
        let close = args.matches('}').count();
        assert_eq!(open, close);
        assert!(!args.contains("{{") && !args.contains("}}"));
    }

    #[test]
    fn coefficients_are_named_sets_for_each_rate() {
        let args = filter_chain_args(&[0; BAND_COUNT], 0, 48_000.0, "x").unwrap();
        // Two bank stages, one set per band and per rate.
        assert_eq!(args.matches("rate = 48000,").count(), 2 * BAND_COUNT);
        assert_eq!(args.matches("rate = 44100,").count(), 2 * BAND_COUNT);
        assert_eq!(args.matches("rate = 96000,").count(), 2 * BAND_COUNT);
        assert!(args.contains("a0 = 1.0"));
        assert!(
            !args.contains("coefficients = [ 0"),
            "flat array form is not accepted by bq_raw"
        );
    }

    #[test]
    fn graph_has_the_two_pass_structure() {
        let bands = [0_i8; BAND_COUNT];
        let args = filter_chain_args(&bands, 0, 48_000.0, "alsa_output.test").unwrap();
        assert_eq!(args.matches("label = bq_raw").count(), 2 * BAND_COUNT);
        assert_eq!(args.matches("label = mixer").count(), 6);
        assert_eq!(args.matches("label = clamp").count(), 1);
        assert!(args.contains("node.passive = true"));
        assert!(args.contains("target.object = \"alsa_output.test\""));
        assert!(args.contains("inputs = [ \"pre:In 1\" ]"));
        assert!(args.contains("outputs = [ \"clamp:Out\" ]"));
    }

    #[test]
    fn every_link_endpoint_is_a_declared_node() {
        let bands = [3_i8, -4, 7, 0, 20, -20, 1, 2, 3, 4];
        let args = filter_chain_args(&bands, 5, 44_100.0, "node.out-1").unwrap();
        let (declared, referenced) = declared_and_referenced(&args);
        assert_ne!(referenced.len(), 0);
        for node in &referenced {
            assert!(
                declared.contains(node),
                "link endpoint {node} is not declared"
            );
        }
    }

    #[test]
    fn rejects_targets_that_could_break_the_spa_json() {
        let bands = [0_i8; BAND_COUNT];
        assert!(filter_chain_args(&bands, 0, 48_000.0, "x\" node.passive = false").is_err());
        assert!(filter_chain_args(&bands, 0, 48_000.0, "").is_err());
        assert!(filter_chain_args(&bands, 0, 48_000.0, "alsa_output.pci-0000_00_1f.3").is_ok());
    }

    #[test]
    fn controls_only_build_matches_the_full_graph() {
        for (bands, preamp) in [
            ([0i8; BAND_COUNT], 0),
            ([6, 4, 2, 0, -2, -4, 0, 3, 5, 7], -3),
        ] {
            let full = build(&bands, preamp, 44_100.0, false);
            let short = build(&bands, preamp, 44_100.0, true);
            assert_eq!(short.controls, full.controls);
        }
    }
}
