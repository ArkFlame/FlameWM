//! Revertible `RandR` arrangements. Keep the full CRTC state until Settings confirms.
use super::*;
use flamewm_api::TransactionId;
use flamewm_api::display::TopologyChange;
use x11rb::protocol::randr::{self, ConnectionExt as RandrConnectionExt};

#[derive(Clone)]
struct CrtcState {
    crtc: randr::Crtc,
    x: i16,
    y: i16,
    mode: randr::Mode,
    rotation: randr::Rotation,
    outputs: Vec<randr::Output>,
}

#[derive(Clone, Copy)]
struct ScreenSize {
    width: u16,
    height: u16,
    mm_width: u32,
    mm_height: u32,
}

pub(crate) struct PendingTopology {
    pub(crate) transaction: TransactionId,
    before: Vec<CrtcState>,
    screen: ScreenSize,
}

fn screen_size(width: u16, height: u16, base: ScreenSize) -> ScreenSize {
    let scaled = |pixels: u16, original: u16, mm: u32| {
        ((u64::from(pixels) * u64::from(mm) / u64::from(original.max(1))) as u32).max(1)
    };
    ScreenSize {
        width,
        height,
        mm_width: scaled(width, base.width, base.mm_width),
        mm_height: scaled(height, base.height, base.mm_height),
    }
}

impl X11Desktop {
    fn resize_randr_screen(&self, size: ScreenSize) -> FlameResult<()> {
        self.conn
            .randr_set_screen_size(
                self.root,
                size.width,
                size.height,
                size.mm_width,
                size.mm_height,
            )
            .map_err(FlameError::io)?
            .check()
            .map_err(FlameError::io)
    }

    fn set_crtcs(&self, states: &[CrtcState]) -> FlameResult<()> {
        for state in states {
            let resources = self
                .conn
                .randr_get_screen_resources_current(self.root)
                .map_err(FlameError::io)?
                .reply()
                .map_err(FlameError::io)?;
            let reply = self
                .conn
                .randr_set_crtc_config(
                    state.crtc,
                    CURRENT_TIME,
                    resources.config_timestamp,
                    state.x,
                    state.y,
                    state.mode,
                    state.rotation,
                    &state.outputs,
                )
                .map_err(FlameError::io)?
                .reply()
                .map_err(FlameError::io)?;
            if reply.status != randr::SetConfig::SUCCESS {
                return Err(FlameError::new(
                    ErrorCode::EngineRejected,
                    "RandR rejected monitor placement",
                ));
            }
        }
        Ok(())
    }

    // Grow first, move CRTCs, then shrink. RandR rejects CRTCs outside the framebuffer.
    fn install_topology(
        &self,
        states: &[CrtcState],
        from: ScreenSize,
        to: ScreenSize,
    ) -> FlameResult<()> {
        let expanded = screen_size(from.width.max(to.width), from.height.max(to.height), from);
        if expanded.width != from.width || expanded.height != from.height {
            self.resize_randr_screen(expanded)?;
        }
        self.set_crtcs(states)?;
        if expanded.width != to.width || expanded.height != to.height {
            self.resize_randr_screen(to)?;
        }
        self.flush()
    }

    pub(crate) fn begin_topology(&mut self, change: &TopologyChange) -> FlameResult<TransactionId> {
        if self.pending_mode.is_some() || self.pending_topology.is_some() {
            return Err(FlameError::new(
                ErrorCode::Busy,
                "RandR transaction already pending",
            ));
        }
        let TopologyChange::SetArrangement(placements) = change else {
            return Err(FlameError::unsupported(
                "this RandR topology operation is not supported",
            ));
        };
        let resources = self
            .conn
            .randr_get_screen_resources_current(self.root)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let geometry = self
            .conn
            .get_geometry(self.root)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let root = &self.conn.setup().roots[self.screen];
        let screen = ScreenSize {
            width: geometry.width,
            height: geometry.height,
            mm_width: u32::from(root.width_in_millimeters),
            mm_height: u32::from(root.height_in_millimeters),
        };
        let mut active = BTreeMap::new();
        for output in resources.outputs {
            let info = self
                .conn
                .randr_get_output_info(output, resources.config_timestamp)
                .map_err(FlameError::io)?
                .reply()
                .map_err(FlameError::io)?;
            // Some drivers cannot sense a sink but still scan out on a CRTC.
            if info.crtc != 0 {
                active.insert(
                    OutputId::new(String::from_utf8_lossy(&info.name)),
                    (output, info.crtc),
                );
            }
        }
        if placements.len() != active.len() || placements.is_empty() {
            return Err(FlameError::invalid(
                "arrangement must include every active output",
            ));
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let (mut width, mut height) = (0i32, 0i32);
        for placement in placements {
            let &(output, crtc) = active
                .get(&placement.output)
                .ok_or_else(|| FlameError::not_found("RandR output not found"))?;
            if !seen.insert(crtc) {
                return Err(FlameError::invalid(
                    "cloned or duplicate outputs cannot be rearranged",
                ));
            }
            let info = self
                .conn
                .randr_get_crtc_info(crtc, resources.config_timestamp)
                .map_err(FlameError::io)?
                .reply()
                .map_err(FlameError::io)?;
            if info.outputs.as_slice() != [output] || info.mode == 0 {
                return Err(FlameError::invalid(
                    "cloned or inactive CRTC cannot be rearranged",
                ));
            }
            let x = i16::try_from(placement.x)
                .map_err(|_| FlameError::invalid("invalid RandR x position"))?;
            let y = i16::try_from(placement.y)
                .map_err(|_| FlameError::invalid("invalid RandR y position"))?;
            if x < 0 || y < 0 {
                return Err(FlameError::invalid("negative RandR position"));
            }
            width = width.max(i32::from(x) + i32::from(info.width));
            height = height.max(i32::from(y) + i32::from(info.height));
            let old = CrtcState {
                crtc,
                x: info.x,
                y: info.y,
                mode: info.mode,
                rotation: info.rotation,
                outputs: info.outputs,
            };
            after.push(CrtcState {
                x,
                y,
                ..old.clone()
            });
            before.push(old);
        }
        let target = screen_size(
            u16::try_from(width).map_err(|_| FlameError::invalid("RandR width exceeds range"))?,
            u16::try_from(height).map_err(|_| FlameError::invalid("RandR height exceeds range"))?,
            screen,
        );
        if let Err(error) = self.install_topology(&after, screen, target) {
            // A previous CRTC may already have moved. Restore the entire original layout.
            let expanded = screen_size(
                screen.width.max(target.width),
                screen.height.max(target.height),
                screen,
            );
            if let Err(rollback) = self.install_topology(&before, expanded, screen) {
                eprintln!("flamewm: RandR topology rollback failed: {rollback}");
            }
            return Err(error);
        }
        self.next_transaction = self.next_transaction.saturating_add(1).max(1);
        let transaction = TransactionId(self.next_transaction);
        self.pending_topology = Some(PendingTopology {
            transaction,
            before,
            screen,
        });
        Ok(transaction)
    }

    pub(crate) fn revert_topology(&mut self, transaction: TransactionId) -> FlameResult<()> {
        let pending = self
            .pending_topology
            .as_ref()
            .filter(|p| p.transaction == transaction)
            .ok_or_else(|| FlameError::not_found("RandR topology transaction not found"))?;
        let geometry = self
            .conn
            .get_geometry(self.root)
            .map_err(FlameError::io)?
            .reply()
            .map_err(FlameError::io)?;
        let current = screen_size(geometry.width, geometry.height, pending.screen);
        self.install_topology(&pending.before, current, pending.screen)?;
        self.pending_topology = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_preserves_pixel_density() {
        let base = ScreenSize {
            width: 1920,
            height: 1080,
            mm_width: 480,
            mm_height: 270,
        };
        let size = screen_size(3200, 1440, base);
        assert_eq!((size.mm_width, size.mm_height), (800, 360));
    }

    /// Requires a disposable Xorg dummy server with DUMMY0 and DUMMY1 active.
    /// Never set this variable to the user's desktop display.
    #[test]
    fn randr_arrangement_and_rollback_on_test_display() {
        let Ok(display) = std::env::var("FLAMEWM_TEST_RANDR_DISPLAY") else {
            return;
        };
        let (conn, screen) = x11rb::connect(Some(&display)).expect("isolated X server");
        let mut desktop = X11Desktop::from_connection(
            Rc::new(conn),
            screen,
            std::sync::Arc::default(),
            Rc::default(),
        )
        .expect("X11 desktop");
        let before = desktop.display_snapshot().unwrap();
        let find = |snapshot: &DisplaySnapshot, id: &str| {
            snapshot
                .outputs
                .iter()
                .find(|output| output.id.as_str() == id)
                .unwrap()
                .geometry
        };
        let first = find(&before, "DUMMY0");
        let second = find(&before, "DUMMY1");
        assert_eq!(
            (first.x, first.y, second.x, second.y),
            (0, 0, first.width, 0)
        );
        let change = TopologyChange::SetArrangement(vec![
            flamewm_api::display::OutputPlacement {
                output: OutputId::new("DUMMY0"),
                x: first.width,
                y: 0,
            },
            flamewm_api::display::OutputPlacement {
                output: OutputId::new("DUMMY1"),
                x: 0,
                y: 0,
            },
        ]);
        let transaction = desktop.begin_topology(&change).expect("apply arrangement");
        let moved = desktop.display_snapshot().unwrap();
        assert_eq!(find(&moved, "DUMMY0").x, first.width);
        assert_eq!(find(&moved, "DUMMY1").x, 0);
        desktop
            .revert_topology(transaction)
            .expect("restore arrangement");
        let restored = desktop.display_snapshot().unwrap();
        assert_eq!(find(&restored, "DUMMY0"), first);
        assert_eq!(find(&restored, "DUMMY1"), second);
    }
}
