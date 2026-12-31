//! `BlurElement`: draws the blurred texture produced by `pass::BlurPool::run` into a physical rect
//! at an alpha. The element id is fixed at construction. Its `CommitCounter` moves only when the
//! texture is replaced, the placement (rect or alpha) changes, or the texture is cleared, so the
//! damage tracker re-draws the rect exactly when the blurred pixels or their placement change.
//!
//! The element never blends a blur result against its own previous frame: it is a plain textured
//! quad with no opaque region, so whatever lies beneath shows through the translucent parts.

use std::borrow::BorrowMut;

use smithay::backend::renderer::Texture;
use smithay::backend::renderer::element::{Element, Id, RenderElement};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, GlesTexture};
use smithay::backend::renderer::glow::{GlowFrame, GlowRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

pub struct BlurElement {
    id: Id,
    commit: CommitCounter,
    texture: Option<GlesTexture>,
    geometry: Rectangle<i32, Physical>,
    alpha: f32,
}

impl BlurElement {
    /// Element with no texture yet. It draws nothing and reports no damage until `set_texture`.
    pub fn new(geometry: Rectangle<i32, Physical>, alpha: f32) -> Self {
        Self {
            id: Id::new(),
            commit: CommitCounter::default(),
            texture: None,
            geometry,
            alpha,
        }
    }

    /// Replaces the blurred texture (after a re-run). Bumps the commit so the rect is damaged.
    #[cfg_attr(test, allow(dead_code))]
    pub fn set_texture(&mut self, texture: GlesTexture) {
        self.texture = Some(texture);
        self.commit.increment();
    }

    /// Drops the texture (radius 0, or the region is gone). Bumps the commit only if one was held.
    pub fn clear_texture(&mut self) {
        if self.texture.take().is_some() {
            self.commit.increment();
        }
    }

    /// Moves or re-alphas the element. Bumps the commit and returns true only when it changed.
    pub fn set_placement(&mut self, geometry: Rectangle<i32, Physical>, alpha: f32) -> bool {
        if self.geometry == geometry && self.alpha == alpha {
            return false;
        }
        self.geometry = geometry;
        self.alpha = alpha;
        self.commit.increment();
        true
    }

    /// True when a blurred texture is held and the element will draw.
    pub fn has_texture(&self) -> bool {
        self.texture.is_some()
    }
}

impl Element for BlurElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        let (w, h) = match &self.texture {
            Some(texture) => {
                let size = texture.size();
                (f64::from(size.w), f64::from(size.h))
            }
            None => (1.0, 1.0),
        };
        Rectangle::<f64, Buffer>::new(Point::from((0.0, 0.0)), Size::from((w, h)))
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        if self.texture.is_none() {
            return DamageSet::default();
        }
        if commit == Some(self.commit) {
            DamageSet::default()
        } else {
            DamageSet::from_slice(&[Rectangle::from_size(self.geometry.size)])
        }
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }
}

impl RenderElement<GlesRenderer> for BlurElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let Some(texture) = &self.texture else {
            return Ok(());
        };
        frame.render_texture_from_to(
            texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            None,
            &[],
        )
    }
}

impl RenderElement<GlowRenderer> for BlurElement {
    fn draw(
        &self,
        frame: &mut GlowFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        RenderElement::<GlesRenderer>::draw(
            self,
            frame.borrow_mut(),
            src,
            dst,
            damage,
            opaque_regions,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new(Point::from((x, y)), Size::from((w, h)))
    }

    #[test]
    fn id_is_stable_across_updates() {
        let mut e = BlurElement::new(rect(0, 0, 100, 30), 1.0);
        let before = e.id().clone();
        e.set_placement(rect(5, 5, 200, 40), 0.5);
        e.clear_texture();
        assert_eq!(e.id(), &before);
    }

    #[test]
    fn placement_bumps_commit_only_when_changed() {
        let mut e = BlurElement::new(rect(0, 0, 100, 30), 1.0);
        let start = e.current_commit();
        assert!(!e.set_placement(rect(0, 0, 100, 30), 1.0));
        assert_eq!(e.current_commit(), start);
        assert!(e.set_placement(rect(0, 0, 101, 30), 1.0));
        assert_ne!(e.current_commit(), start);
        let after_move = e.current_commit();
        assert!(e.set_placement(rect(0, 0, 101, 30), 0.5));
        assert_ne!(e.current_commit(), after_move);
    }

    #[test]
    fn clear_without_texture_keeps_commit() {
        let mut e = BlurElement::new(rect(0, 0, 10, 10), 1.0);
        let start = e.current_commit();
        e.clear_texture();
        assert_eq!(e.current_commit(), start);
        assert!(!e.has_texture());
    }
}
