use super::*;
use crate::settings_jobs::JobFollow;
use flamewm_settings_core::SettingsJob;

impl<T: ControlTransport> SettingsApplication<T> {
    pub fn handle_key_event(
        &mut self,
        event: &UiKeyEvent,
        document: &mut impl UiDocumentAccess,
    ) -> Result<(), String> {
        // Ctrl+Q closes the window, as KDE systemsettings does (KStandardShortcut::Quit).
        if event.phase == UiKeyPhase::Press
            && event.key.eq_ignore_ascii_case("q")
            && event
                .modifiers
                .iter()
                .any(|modifier| modifier.eq_ignore_ascii_case("ctrl"))
        {
            document.request_close();
            return Ok(());
        }
        // Escape cancels an in-progress monitor gesture without ever applying RandR.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && self.monitor_drag.take().is_some()
        {
            return self.settle(document);
        }
        // Escape during a canvas pointer drag puts the node back where the press found it.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && let Some(drag) = self.canvas_drag.take()
        {
            self.canvas_snap = None;
            self.canvas_hint = None;
            if let Some(canvas) = self.display_canvas.as_mut() {
                *canvas = drag.initial;
            }
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Release
            && event.modifiers.is_empty()
            && self.client.ui().page == SettingsPage::Displays
            && !self.keyboard_captured()
        {
            let focused = document.focused_action().map(str::to_owned);
            if self.display_canvas_key(&event.key, focused.as_deref())? {
                return self.settle(document);
            }
        }
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && self.defaults_menu.take().is_some()
        {
            return self.settle(document);
        }
        // Escape clears the sidebar search after following a filtered page as well as while typing.
        if event.phase == UiKeyPhase::Release
            && event.key == "Escape"
            && (self.nav_search_focused
                || (!self.keyboard_captured() && !self.nav_query.is_empty()))
        {
            self.nav_query.clear();
            self.nav_search_focused = false;
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Release && event.key == "Escape" && self.font_search_focused {
            self.font_query.clear();
            self.font_search_focused = false;
            self.font_page = 0;
            return self.settle(document);
        }
        if event.phase == UiKeyPhase::Press
            && !self.keyboard_captured()
            && event.key.eq_ignore_ascii_case("f")
            && event
                .modifiers
                .iter()
                .any(|modifier| modifier.eq_ignore_ascii_case("ctrl"))
        {
            self.execute(SettingsAction::SearchFocus)?;
            return self.settle(document);
        }
        let focused = document.focused_action();
        // Derive every focused-control fact before any branch mutates the document: the branches
        // below need `&mut document` while the `focused` borrow would otherwise still be live.
        // A pointer press does not move keyboard focus, so the pressed-scale flag stands in for
        // it, but another slider that Tab focused owns the arrow keys instead.
        let animation_focused = focused == Some(ANIMATION_SPEED_SLIDER);
        let glass_focused = focused.and_then(glass_slider);
        let integer_focused = focused.and_then(integer_slider);
        let scale_focused = focused == Some(DISPLAY_SCALE_SLIDER)
            || (self.scale_slider_focused
                && glass_focused.is_none()
                && integer_focused.is_none()
                && !animation_focused);
        if event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && !self.keyboard_captured()
            && scale_focused
        {
            if event.key == "Escape" {
                self.scale_slider_focused = false;
                self.scale_drag = None;
                return self.settle(document);
            }
            if event.modifiers.is_empty()
                && matches!(
                    event.key.as_str(),
                    "Left" | "Down" | "Right" | "Up" | "Home" | "End"
                )
            {
                let (output, _, current) = self.scale_selection()?;
                let Some(target) = stepped_slider_key_target(
                    &event.key,
                    i64::from(current),
                    i64::from(DISPLAY_SCALE_MIN),
                    i64::from(DISPLAY_SCALE_MAX),
                    i64::from(DISPLAY_SCALE_STEP),
                ) else {
                    return Ok(());
                };
                let write = match u16::try_from(target) {
                    Ok(target) if target != current => self.submit_job(
                        SettingsJob::SetShellScale {
                            output,
                            percent: target,
                        },
                        JobFollow::None,
                    ),
                    Ok(_) => Ok(()),
                    Err(_) => Err("display scale out of range".to_owned()),
                };
                return self.settle_slider_release(write, document);
            }
        }
        if let Some(slider) = glass_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && !(slider.key == "taskbarOpacityPercent" && self.taskbar_inherits())
            && let Some(current) = self.number_setting(slider.key)
            && let Some(target) =
                slider_key_target(&event.key, current, slider.minimum, slider.maximum)
        {
            let write = if target == current {
                Ok(())
            } else {
                match u8::try_from(target) {
                    Ok(target) => {
                        self.flush_drag_writes()?;
                        self.submit_job(
                            SettingsJob::SetSetting {
                                key: slider.key.to_owned(),
                                value: SettingValue::Percent(target),
                            },
                            JobFollow::None,
                        )
                    }
                    Err(_) => Err("settings slider value out of range".to_owned()),
                }
            };
            return self.settle_slider_release(write, document);
        }
        if let Some(slider) = integer_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && let Ok(current) = self.integer_setting(slider.key)
            && let Some(target) = stepped_slider_key_target(
                if matches!(slider.unit, ValueUnit::Kelvin) {
                    match event.key.as_str() {
                        "Left" | "Up" => "Right",
                        "Right" | "Down" => "Left",
                        "Home" => "End",
                        "End" => "Home",
                        "PageUp" => "PageDown",
                        "PageDown" => "PageUp",
                        key => key,
                    }
                } else {
                    &event.key
                },
                current,
                slider.minimum,
                slider.maximum,
                slider.step,
            )
        {
            if slider.key == "taskbarHeight" {
                let write = if target == current {
                    Ok(())
                } else {
                    self.submit_job(
                        SettingsJob::SetTaskbarHeight(
                            u16::try_from(target).map_err(|_| "taskbar size out of range")?,
                        ),
                        JobFollow::None,
                    )
                };
                return self.settle_slider_release(write, document);
            }
            let write = if target == current {
                Ok(())
            } else {
                self.flush_drag_writes()?;
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: slider.key.to_owned(),
                        value: SettingValue::Integer(target),
                    },
                    JobFollow::None,
                )
            };
            return self.settle_slider_release(write, document);
        }
        if animation_focused
            && event.phase == UiKeyPhase::Release
            && !self.hotkey_armed
            && event.modifiers.is_empty()
            && let Ok(current) = self.integer_setting("animationSpeed")
            && let Some(target) = stepped_slider_key_target(
                &event.key,
                current,
                ANIMATION_SPEED_MIN,
                ANIMATION_SPEED_MAX,
                ANIMATION_SPEED_STEP as i64,
            )
        {
            let write = if target == current {
                Ok(())
            } else {
                self.flush_drag_writes()?;
                self.submit_job(
                    SettingsJob::SetSetting {
                        key: "animationSpeed".to_owned(),
                        value: SettingValue::Integer(target),
                    },
                    JobFollow::None,
                )
            };
            return self.settle_slider_release(write, document);
        }
        let mut captured_key = false;
        if event.phase == UiKeyPhase::Release && self.hotkey_armed {
            self.flush_drag_writes()?;
            if let Some(binding) = bare_super_binding(event) {
                self.finish_hotkey_capture(binding)?;
                captured_key = true;
            } else if !is_modifier_key(&event.key) {
                let binding = if event.modifiers.is_empty() {
                    event.key.clone()
                } else {
                    format!("{}+{}", event.modifiers.join("+"), event.key)
                };
                self.finish_hotkey_capture(&binding)?;
                captured_key = true;
            }
        }
        // Every branch above that touched state already projected it. A key no control consumed
        // (modifier-only presses, text routed to a field, arrow keys on an unfocused slider) must
        // not rebuild every page's nodes; only a committed recorder row needs the full settle.
        if captured_key {
            self.settle(document)
        } else {
            Ok(())
        }
    }
}
