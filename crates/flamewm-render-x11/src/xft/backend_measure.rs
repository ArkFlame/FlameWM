use super::*;

/// Total `named_fonts` faces kept open across all families. Unlike `fonts`
/// (bounded by the clamped pixel sizes and normalized weights) and
/// `fallback_faces` (capped in `fallback`), the family key here is an
/// arbitrary node-chosen string, so the count needs an explicit ceiling.
const MAX_NAMED_FONTS: usize = 128;

impl XftBackend {
    /// Reusable measurement for decorations: true Xft advance when
    /// `XftTextExtentsUtf8` is available, else the canonical layout
    /// estimate (0.58em/char, 1.30em height) so callers never branch.
    ///
    /// # Safety
    /// `display` stays live for the backend lifetime (same as `draw_text`).
    pub unsafe fn measure_text(&mut self, size: f32, weight: u16, text: &str) -> (f32, f32) {
        unsafe { self.measure_text_in(None, size, weight, text) }
    }

    /// [`Self::measure_text`] in `family` (`None` is the document family). It takes the advances of
    /// the same face [`Self::draw_text_in`] paints, so a layout of a node-chosen family breaks and
    /// sizes its lines like the drawn text.
    ///
    /// # Safety
    /// Same contract as [`Self::measure_text`].
    pub unsafe fn measure_text_in(
        &mut self,
        family: Option<&str>,
        size: f32,
        weight: u16,
        text: &str,
    ) -> (f32, f32) {
        // Wrapping measures every growing prefix of a paragraph, so the same advances are asked
        // for many times per layout. A hit skips the XftTextExtentsUtf8 server round trip and the
        // estimate's character scan: only the cached width and the height formula are needed.
        let cacheable = text.len() <= MAX_MEASURE_TEXT_BYTES;
        if cacheable {
            let key = TextMaskRef::new(
                family.unwrap_or(self.preferred_family.as_str()),
                text,
                size,
                weight,
                0,
            );
            if let Some(width) = self.measures.get(&key as &dyn MaskKeyView).copied() {
                return (width, (size.max(1.0) * 1.30).round());
            }
        }
        let estimate = xft_measure_estimate(text, size);
        if text.is_empty() {
            return estimate;
        }
        let font = match family {
            Some(family) => unsafe { self.font_for_family(family, size, weight) },
            None => unsafe { self.font_for(size, weight) },
        };
        let Ok(font) = font else {
            return estimate;
        };
        if self.api.text_extents_utf8.is_none() {
            return estimate;
        }
        // Same face split as `draw_glyphs`, so a fallback character measures in the face that draws it.
        let key = fallback::font_key(size, weight, false);
        // Measures the string that is drawn (see `draw_glyphs`).
        let drawn = flamewm_render_core::visual_text(text);
        let runs = unsafe { self.face_runs(key, font, &drawn) };
        let width = unsafe { self.runs_width(&runs, &drawn) };
        if cacheable {
            // One out, one in: wrapping re-measures growing prefixes, so a
            // wholesale clear threw away exactly the entries about to be asked
            // for again.
            if self.measures.len() >= MAX_MEASURE_ENTRIES
                && let Some(oldest) = self.measures.keys().next().cloned()
            {
                self.measures.remove(&oldest);
            }
            self.measures.insert(
                TextMaskKey::new(
                    family.unwrap_or(self.preferred_family.as_str()),
                    text,
                    size,
                    weight,
                    0,
                ),
                width,
            );
        }
        (width, estimate.1)
    }

    /// Char index of the caret nearest `x` (run-relative px) when `text` is drawn in `family` (`None`
    /// is the document family). Widths come from [`Self::measure_text_in`] of the drawn prefixes, so a
    /// click on right-to-left text lands on the boundary its caret is drawn at.
    ///
    /// # Safety
    /// Same contract as [`Self::measure_text`].
    pub unsafe fn char_index_at_in(
        &mut self,
        family: Option<&str>,
        size: f32,
        weight: u16,
        text: &str,
        x: f32,
    ) -> usize {
        flamewm_render_core::visual_char_index_at(text, x, |prefix| {
            // SAFETY: the caller upholds the live-display contract of `measure_text`.
            unsafe { self.measure_text_in(family, size, weight, prefix) }.0
        })
    }

    pub(super) unsafe fn font_for(
        &mut self,
        size: f32,
        weight: u16,
    ) -> Result<*mut XftFont, String> {
        unsafe { self.font_at(size, weight, false) }
    }

    /// Face for the A8 text-shadow masks at `size`/`weight`: greyscale coverage, see [`FontKey::gray`].
    pub(super) unsafe fn font_for_mask(
        &mut self,
        size: f32,
        weight: u16,
    ) -> Result<*mut XftFont, String> {
        unsafe { self.font_at(size, weight, true) }
    }

    unsafe fn font_at(
        &mut self,
        size: f32,
        weight: u16,
        gray: bool,
    ) -> Result<*mut XftFont, String> {
        let key = FontKey {
            pixels: size.round().clamp(6.0, 96.0) as u16,
            weight: normalize_weight(weight),
            gray,
        };
        if let Some(font) = self.fonts.get(&key).copied() {
            return Ok(font);
        }
        let family = self.preferred_family.clone();
        // SAFETY: `open_font` only reads the live display and screen this backend owns.
        let font = unsafe { self.open_font(&family, key) }?;
        self.fonts.insert(key, font);
        Ok(font)
    }

    /// Font for `family` at `size`/`weight`. The document family goes through [`Self::font_for`]; any
    /// other family gets its own cached face, opened once and closed with the backend.
    pub(super) unsafe fn font_for_family(
        &mut self,
        family: &str,
        size: f32,
        weight: u16,
    ) -> Result<*mut XftFont, String> {
        if family == self.preferred_family {
            return unsafe { self.font_for(size, weight) };
        }
        let key = FontKey {
            pixels: size.round().clamp(6.0, 96.0) as u16,
            weight: normalize_weight(weight),
            gray: false,
        };
        if let Some(font) = self
            .named_fonts
            .get(family)
            .and_then(|fonts| fonts.get(&key))
            .copied()
        {
            return Ok(font);
        }
        // SAFETY: as for `font_for`; the new face is owned by `named_fonts` from here on.
        let font = unsafe { self.open_font(family, key) }?;
        // Bound total named faces: at the cap, close one retained family's
        // faces before inserting (a single family can itself approach the
        // cap across sizes/weights, so wholesale drain would thrash every
        // hot face on each new size). The new face is not in the map yet,
        // and no caller holds a pointer into it across this `&mut self`
        // miss path.
        let mut retained: usize = self.named_fonts.values().map(|fonts| fonts.len()).sum();
        while retained >= MAX_NAMED_FONTS {
            let Some(victim) = self.named_fonts.keys().next().cloned() else {
                break;
            };
            if let Some(fonts) = self.named_fonts.remove(&victim) {
                retained -= fonts.len();
                for (_, face) in fonts {
                    // SAFETY: evicted faces were opened on `self.display` and are owned only here.
                    unsafe { (self.api.font_close)(self.display, face) };
                }
            }
        }
        self.named_fonts
            .entry(family.to_string())
            .or_default()
            .insert(key, font);
        Ok(font)
    }

    /// Opens `family` at `key`, trying the family first and the shared UI fallbacks after it. A
    /// family fontconfig does not know falls back exactly like the document family does.
    unsafe fn open_font(&self, family: &str, key: FontKey) -> Result<*mut XftFont, String> {
        let weight_name = match key.weight {
            0..=400 => "regular",
            401..=500 => "medium",
            501..=600 => "semibold",
            _ => "bold",
        };
        let mut families = Vec::with_capacity(4);
        families.push(family);
        if family != "IBM Plex Sans" {
            families.push("IBM Plex Sans");
        }
        families.extend(["Noto Sans", "DejaVu Sans", "sans-serif"]);

        // Draw and measure faces carry no antialias/hinting/rgba override, so the user's fontconfig
        // (KDE Plasma's font settings included) decides them. Shadow-mask faces force greyscale.
        let coverage = if key.gray {
            ":antialias=true:rgba=none"
        } else {
            ""
        };
        for family in families {
            let pattern = format!(
                "{}:pixelsize={}:weight={weight_name}{coverage}",
                escape_pattern_family(family),
                key.pixels
            );
            let c_pattern =
                CString::new(pattern).map_err(|_| "font pattern contains NUL".to_string())?;
            // SAFETY: `display` is live per `new`'s contract and `c_pattern` stays
            // alive for the call; NULL return is handled by trying the next family.
            let font =
                unsafe { (self.api.font_open_name)(self.display, self.screen, c_pattern.as_ptr()) };
            if !font.is_null() {
                return Ok(font);
            }
        }
        Err(format!("Xft could not open a UI font at {} px", key.pixels))
    }

    pub(super) unsafe fn color_for(&mut self, color: Color) -> Result<XftColor, String> {
        if let Some(value) = self.colors.get(&color).copied() {
            return Ok(value);
        }
        let (red, green, blue, alpha) = xrender_color_for(color);
        let render = XRenderColor {
            red,
            green,
            blue,
            alpha,
        };
        let mut allocated = XftColor {
            pixel: 0,
            color: render,
        };
        // SAFETY: `display`/`visual`/`colormap` are live per the backend contract;
        // `render`/`allocated` are valid stack references for the duration of the call.
        if unsafe {
            (self.api.color_alloc_value)(
                self.display,
                self.visual,
                self.colormap,
                &render,
                &mut allocated,
            )
        } == 0
        {
            return Err(format!(
                "XftColorAllocValue failed for rgba({},{},{},{})",
                color.r, color.g, color.b, color.a
            ));
        }
        // Bound the colour cache: at the cap one entry is freed before the insert. Colours are only used
        // inside one `draw_glyphs` call, which fetches its colour once, so the evicted one is unreferenced.
        if self.colors.len() >= MAX_COLOR_ENTRIES
            && let Some(victim) = self.colors.keys().next().copied()
            && let Some(mut evicted) = self.colors.remove(&victim)
        {
            // SAFETY: the display, visual and colormap remain live; the evicted colour was allocated with
            // the same triple in this function and is freed exactly once.
            unsafe {
                (self.api.color_free)(self.display, self.visual, self.colormap, &mut evicted);
            }
        }
        self.colors.insert(color, allocated);
        Ok(allocated)
    }

    /// Release Xft-owned display resources while the display is live, then
    /// transfer the dynamic-library handles to the display lifetime owner.
    /// Function pointers and Xft objects are never allowed to outlive these
    /// handles; the returned libraries must remain alive through XCloseDisplay.
    pub(crate) unsafe fn into_deferred_libraries(mut self) -> Vec<DynamicLibrary> {
        let latched = self.latched();
        let libraries: Vec<_> = [self._xft_library.take(), self._fontconfig_library.take()]
            .into_iter()
            .flatten()
            .collect();
        // Drop releases the Xft objects (or skips on a latched connection) while
        // the taken library handles are still loaded in this frame.
        drop(self);
        if latched {
            // The display owner skips XCloseDisplay on a latched connection:
            // leak the handles rather than unload them before display teardown.
            for library in libraries {
                std::mem::forget(library);
            }
            return Vec::new();
        }
        libraries
    }

    /// True when the connection is latched dead: no X call is safe and the
    /// display owner skips `XCloseDisplay`, so native handles must be leaked.
    fn latched(&self) -> bool {
        crate::xlib::x_io_broken() || crate::xlib::x_error_seen()
    }

    pub(super) unsafe fn release_resources(&mut self) {
        self.fallback_for.clear();
        for (_, face) in self.fallback_faces.drain(..) {
            if face.is_null() {
                continue;
            }
            // SAFETY: drained fallback faces were opened on `self.display` and are owned only here.
            unsafe { (self.api.font_close)(self.display, face) };
        }
        for (_, mut color) in self.colors.drain() {
            // SAFETY: the display, visual, and colormap remain live; drained colors are backend-owned.
            unsafe { (self.api.color_free)(self.display, self.visual, self.colormap, &mut color) };
        }
        for (_, font) in self.fonts.drain() {
            if font.is_null() {
                continue;
            }
            // SAFETY: the display remains live and the drained font is closed exactly once.
            unsafe { (self.api.font_close)(self.display, font) };
        }
        for (_, fonts) in self.named_fonts.drain() {
            for (_, font) in fonts {
                if font.is_null() {
                    continue;
                }
                // SAFETY: the display remains live and the drained font is closed exactly once.
                unsafe { (self.api.font_close)(self.display, font) };
            }
        }
        if !self.draw.is_null() {
            // SAFETY: `draw` is a live backend-owned handle and its library remains loaded.
            unsafe { (self.api.draw_destroy)(self.draw) };
            self.draw = ptr::null_mut();
        }
    }
}

impl Drop for XftBackend {
    fn drop(&mut self) {
        if self.latched() {
            // A latched connection means an X call may touch freed Xlib state,
            // and the display owner skips XCloseDisplay. Forget the native
            // handles and keep the dynamic libraries loaded, like XcursorBackend.
            self.fallback_for.clear();
            self.fallback_faces.clear();
            self.fonts.clear();
            self.named_fonts.clear();
            self.colors.clear();
            self.draw = ptr::null_mut();
            if let Some(library) = self._xft_library.take() {
                std::mem::forget(library);
            }
            if let Some(library) = self._fontconfig_library.take() {
                std::mem::forget(library);
            }
            return;
        }
        // SAFETY: teardown only touches backend-owned Xft handles while `display`
        // remains live; draining first guarantees each handle is freed once.
        unsafe { self.release_resources() };
    }
}

/// Escapes a family name for an Xft/fontconfig pattern string. The pattern grammar treats `\`, `-`, `:`, `,` and
/// `=` as syntax, so a family such as `Source Code Pro, Semibold` or `Foo-Bar` must be written with a backslash
/// before each of them or the name is cut short and silently resolves to another font.
pub(super) fn escape_pattern_family(family: &str) -> String {
    let mut escaped = String::with_capacity(family.len());
    for character in family.chars() {
        if matches!(character, '\\' | '-' | ':' | ',' | '=') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod pattern_family_tests {
    use super::escape_pattern_family;

    #[test]
    fn plain_family_names_are_unchanged() {
        assert_eq!(escape_pattern_family("DejaVu Serif"), "DejaVu Serif");
    }

    #[test]
    fn pattern_syntax_characters_are_escaped() {
        assert_eq!(
            escape_pattern_family("Foo-Bar: X,Y=Z\\"),
            "Foo\\-Bar\\: X\\,Y\\=Z\\\\"
        );
    }
}
