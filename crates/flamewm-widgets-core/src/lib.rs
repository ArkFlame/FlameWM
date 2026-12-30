//! Desktop widget domain: the persisted widget store, the slot grid geometry and the
//! widget text/gauge layout. Pure policy; the desktop facade owns the native surfaces.

pub mod widget_grid;
pub mod widget_text;
pub mod widgets;

#[cfg(test)]
mod bench_widgets;
