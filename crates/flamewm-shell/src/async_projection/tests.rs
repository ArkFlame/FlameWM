//! Shared fixtures for the async projection test modules.
use super::*;
use flamewm_api::applications::DesktopApplication;

#[cfg(test)]
#[macro_export]
macro_rules! noop_document_overflow {
    () => {
        fn overflow(
            &mut self,
            _: &str,
            _: flamewm_ui_x11::Overflow,
            _: flamewm_ui_x11::Overflow,
        ) -> Result<(), String> {
            Ok(())
        }
    };
}

#[derive(Default)]
pub(crate) struct FakeDoc {
    pub(crate) texts: HashMap<String, String>,
    pub(crate) images: Vec<String>,
    pub(crate) visible: HashMap<String, bool>,
    pub(crate) fills: HashMap<String, UiColor>,
    pub(crate) sizes: HashMap<String, (f32, f32)>,
    pub(crate) positions: HashMap<String, (f32, f32)>,
    /// Per-node override revision, as the real document keeps it: every paint takes a fresh one,
    /// a reset removes it.
    pub(crate) revisions: HashMap<String, u64>,
    pub(crate) revision_counter: u64,
}

impl FakeDoc {
    fn paint(&mut self, id: &str) {
        self.images.push(id.to_owned());
        self.revision_counter += 1;
        self.revisions.insert(id.to_owned(), self.revision_counter);
    }
}

impl UiDocumentAccess for FakeDoc {
    fn text(&mut self, id: &str, text: String) -> Result<(), String> {
        self.texts.insert(id.to_owned(), text);
        Ok(())
    }
    fn image_rgb8(&mut self, id: &str, _image: RuntimeImage) -> Result<(), String> {
        self.paint(id);
        Ok(())
    }
    fn image_rgba8(&mut self, id: &str, _image: RuntimeImage) -> Result<(), String> {
        self.paint(id);
        Ok(())
    }
    fn image_reset(&mut self, id: &str) -> Result<(), String> {
        self.revisions.remove(id);
        Ok(())
    }
    fn image_revision_of(&self, id: &str) -> Option<u64> {
        self.revisions.get(id).copied()
    }
    fn visible(&mut self, id: &str, v: bool) -> Result<(), String> {
        self.visible.insert(id.to_owned(), v);
        Ok(())
    }
    fn toggle(&mut self, _: &str, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn position(&mut self, id: &str, left: f32, top: f32) -> Result<(), String> {
        self.positions.insert(id.to_owned(), (left, top));
        Ok(())
    }
    fn size(&mut self, id: &str, width: f32, height: f32) -> Result<(), String> {
        self.sizes.insert(id.to_owned(), (width, height));
        Ok(())
    }
    fn background(&mut self, id: &str, color: UiColor) -> Result<(), String> {
        self.fills.insert(id.to_owned(), color);
        Ok(())
    }
    fn border(&mut self, _: &str, _: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn background_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn foreground(&mut self, _: &str, _: UiColor) -> Result<(), String> {
        Ok(())
    }
    fn foreground_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn border_clear(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn layer(&mut self, _: &str, _: flamewm_ui_core::style::UiLayer) -> Result<(), String> {
        Ok(())
    }
    crate::noop_document_overflow!();
    fn font_size(&mut self, _: &str, _: f32) -> Result<(), String> {
        Ok(())
    }
    fn font_weight(&mut self, _: &str, _: u16) -> Result<(), String> {
        Ok(())
    }
    fn attribute(&mut self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn layout_box(&self, id: &str, _viewport: (f32, f32)) -> Option<(f32, f32, f32, f32)> {
        // Synthetic layout for the Start rows measured from the stylesheet's 36px row height.
        // A row the projection hid collapses exactly as it does in the live document, so a
        // measurement taken before a projection made its rows visible resolves no pitch.
        let row = id.starts_with("start-app-slot-") || id.starts_with("start-session-");
        let laid_out = self.visible.get(id).copied().unwrap_or(true);
        (row && laid_out).then_some((0.0, 0.0, 255.0, 36.0))
    }
}

pub(super) fn test_image(source: &str) -> RuntimeImage {
    sized_test_image(source, 1)
}

pub(super) fn project_changed(
    view: PanelView<'_>,
    changed: crate::runtime::ChangedDomains,
) -> FakeDoc {
    let mut doc = FakeDoc::default();
    project_panel_for_changed(&mut doc, view, None, &mut TaskIconCache::default(), changed)
        .expect("projects");
    doc
}

pub(super) fn tray_visibility(document: &FakeDoc) -> HashMap<String, bool> {
    document
        .visible
        .iter()
        // tray-usage is width-gated by the full projection only; the scoped tray update leaves it.
        .filter(|(id, _)| {
            (id.starts_with("tray-") && id.as_str() != "tray-usage")
                || id.as_str() == "clock-button"
        })
        .map(|(id, &visible)| (id.clone(), visible))
        .collect()
}

pub(crate) fn project_start_doc(
    model: &StartModel,
    category: StartCategory,
    query: &str,
) -> FakeDoc {
    project_start_doc_with(model, category, query, false, false)
}

pub(crate) fn project_start_doc_with(
    model: &StartModel,
    category: StartCategory,
    query: &str,
    show_all_programs_button: bool,
    show_search_box: bool,
) -> FakeDoc {
    let mut doc = FakeDoc::default();
    project_start_unified(
        &mut doc,
        model,
        category,
        query,
        &SessionCapabilities::default(),
        show_all_programs_button,
        show_search_box,
        None,
        0,
    )
    .expect("projects");
    doc
}

pub(super) fn sized_test_image(source: &str, side: u32) -> RuntimeImage {
    RuntimeImage {
        source: source.to_owned(),
        width: side,
        height: side,
        pixels: vec![0; side as usize * side as usize * 4],
    }
}

pub(crate) fn start_test_app(id: &str, name: &str, category: &str) -> DesktopApplication {
    DesktopApplication {
        id: flamewm_api::DesktopAppId::new(id),
        name: name.to_owned(),
        generic_name: String::new(),
        comment: String::new(),
        startup_wm_class: String::new(),
        argv: Vec::new(),
        keywords: Vec::new(),
        icon_name: "missing-icon".to_owned(),
        categories: vec![category.to_owned()],
    }
}
