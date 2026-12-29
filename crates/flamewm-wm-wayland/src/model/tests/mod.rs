use super::*;
use flamewm_api::shortcuts::{ACTION_LAUNCHER, ACTION_WINDOW_SWITCH, ACTION_WINDOW_SWITCH_PREV};
use flamewm_api::workspace::GridDirection as D;
use flamewm_platform::shortcuts::ShortcutRegistry;

const WORK: Rect = Rect::new(0, 0, 1000, 700);
/// An output large enough that the cascade never reaches its edge, so placement is the raw step.
const SCREEN: Rect = Rect::new(0, 0, 4096, 4096);

fn model_with(ids: &[WindowId]) -> WindowModel {
    let mut model = WindowModel::new(4);
    for id in ids {
        let rect = model.cascade_rect(0, SCREEN);
        model.add(*id, rect, 0);
    }
    model
}

mod part01;

mod part02;

mod client_min;
mod decoration;
mod fullscreen;
mod part03;

mod part04;
mod resize_grid;
mod resize_scale;
