//! Global desktop equalizer model.
//!
//! - [`dsp`]: band centres, the qmmp gain mappings and the per-band IIR (biquad) coefficients.
//! - [`presets`]: the built-in presets, values copied from qmmp's `eq.preset` (`skinned` UI).
//! - [`graph`]: the `PipeWire` `filter-chain` module arguments that realise the response.
//! - [`settings`]: the user's state (enabled, bands, preamp, custom presets) and its file format.
//! - [`owner`]: the process that keeps the filter chain loaded in the `PipeWire` server.
//!
//! Attribution: the band layout, gain mappings, preset values and the two-pass structure are taken
//! from qmmp 2.4.2 (`src/qmmp/equ/iir_cfs.c`, `iir_fpu.c`, `src/qmmp/outputwriter.cpp`,
//! `src/plugins/Ui/skinned/resources/eq.preset`; GPL-2.0). The code here is a re-implementation of
//! those formulas, not a copy of the C sources.

pub mod dsp;
pub mod graph;
pub mod owner;
pub mod presets;
pub mod settings;

pub use dsp::BAND_COUNT;
