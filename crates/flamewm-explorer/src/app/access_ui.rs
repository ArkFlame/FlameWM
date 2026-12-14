use super::super::*;
use flamewm_explorer::access::{self, Diagnosis, Fix, Operation};

impl ExplorerApp {
    /// Shows the "Permission denied" popup for a failed open or listing of `path`. The status line
    /// keeps the plain error too, so the failure is never silent.
    pub(crate) fn open_access_dialog(
        &mut self,
        path: &Path,
        kind: std::io::ErrorKind,
        operation: Operation,
    ) {
        let diagnosis = access::diagnose_path(path, kind, operation);
        self.model.status = format!("{}: {}", diagnosis.title, diagnosis.message);
        self.dialog = Some(Dialog::Access { diagnosis });
        self.dialog_focus = 0;
    }

    /// Runs the fix behind a popup button. `primary`/`secondary` index the diagnosis fixes.
    pub(crate) fn run_access_fix(&mut self, diagnosis: Diagnosis, slot: &str) {
        let index = match slot {
            "primary" => 0,
            "secondary" => 1,
            _ => return,
        };
        let Some(&fix) = diagnosis.fixes.get(index) else {
            return;
        };
        // One fix at a time: a second dispatch while one runs would race the first.
        if self.refuse_if_busy() {
            return;
        }
        match fix {
            Fix::FixPermissions => {
                let path = diagnosis.path.clone();
                // The folder the popup was opened from; a success navigates there only if the tab still shows it.
                let origin = self.model.tab().path().to_path_buf();
                // The recursive unlock walks the tree: run it on its own named thread (an unbounded walk
                // must not hold the shared aux lanes), the result comes back as `PermissionsFixed`.
                // Without an event loop (tests) it runs in place.
                let Some((tx, wake)) = self
                    .events
                    .as_ref()
                    .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
                else {
                    let result = access::unlock_owned_tree(&path).map_err(|e| e.to_string());
                    self.permissions_fixed(path, origin, result);
                    return;
                };
                self.busy = true;
                self.model.status = format!("Fixing permissions: {}…", path.display());
                let spawned = std::thread::Builder::new()
                    .name("flamewm-explorer-unlock".into())
                    .spawn(move || {
                        let mut wake = wake;
                        let result = access::unlock_owned_tree(&path).map_err(|e| e.to_string());
                        // Undelivered only once the window is shutting down: no receiver is left
                        // to clear `busy`, so there is nothing to report from this thread.
                        let _delivered = send_wake(
                            &mut wake,
                            &tx,
                            WorkerResult::PermissionsFixed {
                                path,
                                origin,
                                result,
                            },
                        );
                    });
                if let Err(error) = spawned {
                    // No worker means no `PermissionsFixed`: clear here or busy stays stuck.
                    self.busy = false;
                    self.model.status =
                        format!("Fix permissions failed: could not start worker: {error}");
                }
            }
            Fix::TakeOwnership | Fix::DeleteAsAdministrator => {
                // polkit may wait for an authentication agent: run it off the UI thread and report back.
                let Some((tx, wake)) = self
                    .events
                    .as_ref()
                    .and_then(|(tx, wake)| Some((tx.clone(), wake.try_clone().ok()?)))
                else {
                    self.model.status = "Administrator action needs the event loop".into();
                    return;
                };
                self.busy = true;
                self.model.status = format!("{} (waiting for authentication)…", fix.label());
                let submitted = aux_pool().submit_checked(move || {
                    let mut wake = wake;
                    let done = access::run_pkexec(fix, &diagnosis.path);
                    // Undelivered only once the window is shutting down: no receiver is left to
                    // clear `busy`, so there is nothing to report from this thread.
                    let _delivered = send_wake(&mut wake, &tx, WorkerResult::Completed(done));
                });
                if let Err(error) = submitted {
                    // No worker means no `Completed`: clear here or busy stays stuck.
                    self.busy = false;
                    self.model.status =
                        format!("{} failed: could not start worker: {error}", fix.label());
                }
            }
        }
    }
    /// Outcome of "Fix permissions": enters the folder on success, otherwise keeps the error in the status.
    pub(crate) fn permissions_fixed(
        &mut self,
        path: PathBuf,
        origin: PathBuf,
        result: Result<(), String>,
    ) {
        // Completion of the dispatched fix: the only clear for the "Fixing permissions" busy.
        self.busy = false;
        match result {
            Ok(()) => {
                self.model.status = format!("Permissions fixed: {}", path.display());
                // Navigate only if the tab still shows the folder the popup came from; otherwise the status is enough.
                if self.model.tab().path() == origin.as_path() {
                    self.navigate(path);
                }
            }
            Err(error) => self.model.status = format!("Fix permissions failed: {error}"),
        }
    }

    /// Routes a failed local create/rename (text-only result) to the popup. Returns true when shown.
    #[allow(dead_code)] // no caller wired yet; the text-only completion route is not connected
    pub(crate) fn access_from_completed(&mut self, message: &str) -> bool {
        if !access::message_is_access_denied(message) {
            return false;
        }
        let Some((path, operation)) = self.op_path.take() else {
            return false;
        };
        let kind = if message.to_ascii_lowercase().contains("read-only") {
            std::io::ErrorKind::ReadOnlyFilesystem
        } else {
            std::io::ErrorKind::PermissionDenied
        };
        self.open_access_dialog(&path, kind, operation);
        true
    }

    /// Routes the first permission refusal of a batch (delete, trash, paste, drop) to the popup.
    /// Removals diagnose the entry itself; copies and moves diagnose the folder they write into.
    pub(crate) fn access_from_batch(&mut self, report: &BatchReport, action: &str) {
        let Some((source, kind)) = report.first_access_denied.clone() else {
            return;
        };
        let (target, operation) = match action {
            "Deleted" | "Trashed" | "Emptied Trash" => (source, Operation::Delete),
            _ => (self.model.tab().path().to_path_buf(), Operation::Open),
        };
        self.open_access_dialog(&target, kind, operation);
    }
}
