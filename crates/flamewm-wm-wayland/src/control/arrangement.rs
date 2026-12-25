//! Revertible native output arrangements, projected during the control turn and applied
//! together to the compositor immediately after that turn.
use super::*;

fn current_placements(mirror: &Mirror) -> Vec<OutputPlacement> {
    mirror
        .outputs
        .iter()
        .map(|output| OutputPlacement {
            output: output.id.clone(),
            x: output.geometry.x,
            y: output.geometry.y,
        })
        .collect()
}

/// A scale change can resize outputs during the confirmation interval. Reconnect the original
/// positions using the current sizes before reverting, so a stale origin cannot strand the pointer.
fn restored_placements(
    mirror: &Mirror,
    before: &[OutputPlacement],
) -> FlameResult<Vec<OutputPlacement>> {
    if before.len() != mirror.outputs.len() {
        return Err(FlameError::not_found(
            "display topology changed before rollback",
        ));
    }
    let rects = before
        .iter()
        .map(|placement| {
            let output = mirror
                .outputs
                .iter()
                .find(|output| output.id == placement.output)
                .ok_or_else(|| {
                    FlameError::not_found("display output disappeared before rollback")
                })?;
            Ok(crate::model::Rect::new(
                placement.x,
                placement.y,
                output.geometry.width,
                output.geometry.height,
            ))
        })
        .collect::<FlameResult<Vec<_>>>()?;
    let repaired = crate::output_layout::repair_arrangement(&rects)
        .ok_or_else(|| FlameError::invalid("previous output arrangement cannot be restored"))?;
    Ok(before
        .iter()
        .zip(repaired)
        .map(|(placement, rect)| OutputPlacement {
            output: placement.output.clone(),
            x: rect.x,
            y: rect.y,
        })
        .collect())
}

/// Project only after validating the whole set. Work areas are local to their output and
/// move by the same delta; the next compositor sync supplies their authoritative values.
fn project(mirror: &mut Mirror, placements: &[OutputPlacement]) -> FlameResult<()> {
    if placements.is_empty() || placements.len() != mirror.outputs.len() {
        return Err(FlameError::invalid("arrangement must place every output"));
    }
    let mut rects = Vec::with_capacity(placements.len());
    for (index, placement) in placements.iter().enumerate() {
        let output = mirror
            .outputs
            .iter()
            .find(|output| output.id == placement.output)
            .ok_or_else(|| FlameError::not_found("display output not found"))?;
        if placements[..index]
            .iter()
            .any(|p| p.output == placement.output)
            || placement.x < 0
            || placement.y < 0
            || placement.x.checked_add(output.geometry.width).is_none()
            || placement.y.checked_add(output.geometry.height).is_none()
        {
            return Err(FlameError::invalid("invalid output arrangement"));
        }
        rects.push(crate::model::Rect::new(
            placement.x,
            placement.y,
            output.geometry.width,
            output.geometry.height,
        ));
    }
    if !crate::output_layout::valid_arrangement(&rects) {
        return Err(FlameError::invalid(
            "outputs must form one connected, nonoverlapping layout",
        ));
    }
    for placement in placements {
        let output = mirror
            .outputs
            .iter_mut()
            .find(|o| o.id == placement.output)
            .expect("validated output");
        let (dx, dy) = (
            placement.x.saturating_sub(output.geometry.x),
            placement.y.saturating_sub(output.geometry.y),
        );
        output.geometry.x = placement.x;
        output.geometry.y = placement.y;
        if let Some((_, area)) = mirror
            .work_areas
            .iter_mut()
            .find(|(id, _)| *id == placement.output)
        {
            area.x = area.x.saturating_add(dx);
            area.y = area.y.saturating_add(dy);
        }
    }
    mirror.display_revision = mirror.display_revision.wrapping_add(1).max(1);
    Ok(())
}

impl WaylandDesktop {
    pub(super) fn begin_arrangement(
        &self,
        placements: &[OutputPlacement],
    ) -> FlameResult<TransactionId> {
        if self.pending_arrangement.borrow().is_some() {
            return Err(FlameError::new(
                ErrorCode::Busy,
                "display transaction already pending",
            ));
        }
        let mut mirror = self.mirror.borrow_mut();
        if !mirror.connector_output_ids {
            return Err(FlameError::unsupported(
                "nested output arrangement is controlled by the host",
            ));
        }
        let before = current_placements(&mirror);
        project(&mut mirror, placements)?;
        let transaction = TransactionId(self.next_display_transaction.get());
        self.next_display_transaction
            .set(transaction.0.wrapping_add(1).max(1));
        let status = Rc::new(Cell::new(ArrangementStatus::Queued));
        *self.pending_arrangement.borrow_mut() = Some((transaction, before, Rc::clone(&status)));
        self.commands
            .borrow_mut()
            .push(Command::SetOutputArrangement(placements.to_vec(), status));
        Ok(transaction)
    }

    pub(super) fn finish_arrangement(
        &self,
        transaction: TransactionId,
        keep: bool,
    ) -> FlameResult<()> {
        let mut pending = self.pending_arrangement.borrow_mut();
        let Some((id, before, status)) = pending.as_ref() else {
            return Err(FlameError::not_found("display transaction not found"));
        };
        if *id != transaction {
            return Err(FlameError::not_found("display transaction not found"));
        }
        if keep {
            match status.get() {
                ArrangementStatus::Queued => {
                    return Err(FlameError::new(
                        ErrorCode::Busy,
                        "output arrangement has not been applied yet",
                    ));
                }
                ArrangementStatus::Rejected => {
                    return Err(FlameError::new(
                        ErrorCode::Conflict,
                        "output arrangement was rejected",
                    ));
                }
                ArrangementStatus::Applied => {}
            }
        } else if status.get() != ArrangementStatus::Rejected {
            // A disconnected output makes rollback invalid; never move only a subset.
            let result = (|| {
                let mut mirror = self.mirror.borrow_mut();
                let placements = restored_placements(&mirror, before)?;
                project(&mut mirror, &placements)?;
                Ok(placements)
            })();
            let placements = match result {
                Ok(placements) => placements,
                Err(error) => {
                    *pending = None;
                    return Err(error);
                }
            };
            self.commands
                .borrow_mut()
                .push(Command::SetOutputArrangement(
                    placements,
                    Rc::new(Cell::new(ArrangementStatus::Queued)),
                ));
        }
        *pending = None;
        Ok(())
    }
}
