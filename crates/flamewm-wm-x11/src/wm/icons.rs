//! Catalog icon job submission, completion, and deferred-icon bookkeeping.
use super::*;

pub(super) fn icon_completion_matches(
    current_token: u64,
    expected_key: Option<&flamewm_integrations_linux::icons::IconKey>,
    result_token: u64,
    result_key: &flamewm_integrations_linux::icons::IconKey,
) -> bool {
    current_token == result_token && expected_key == Some(result_key)
}

/// Parks a HIGH job for `client`. A job already parked for that client is replaced and returned, so the
/// caller can release its requester ticket.
pub(super) fn retain_deferred_icon_job(
    deferred: &mut HashMap<Window, (u64, flamewm_integrations_linux::icon_service::IconJob)>,
    client: Window,
    token: u64,
    job: flamewm_integrations_linux::icon_service::IconJob,
) -> Option<(u64, flamewm_integrations_linux::icon_service::IconJob)> {
    deferred.insert(client, (token, job))
}

/// Releases one `(client, token)` requester ticket of `key`, pushed by `request_catalog_icon` before
/// the job was submitted. Call it when that job will never complete, so the entry cannot outlive the
/// request. The key is dropped once no requester remains.
pub(super) fn forget_icon_requester(
    requests: &mut HashMap<flamewm_integrations_linux::icons::IconKey, Vec<(Window, u64)>>,
    key: &flamewm_integrations_linux::icons::IconKey,
    client: Window,
    token: u64,
) {
    let Some(requesters) = requests.get_mut(key) else {
        return;
    };
    if let Some(index) = requesters
        .iter()
        .position(|&ticket| ticket == (client, token))
    {
        requesters.swap_remove(index);
    }
    if requesters.is_empty() {
        requests.remove(key);
    }
}

/// Semantic name of the generic application glyph shown when a catalog icon cannot be resolved.
/// A semantic lookup always yields a raster (theme first, then the packaged generic glyph).
const GENERIC_CATALOG_ICON: &str = "application-x-executable";

/// Key of the generic glyph at the failed key's size and generation. `None` when `failed` already
/// is the generic key, so a failing generic glyph is reported as missing instead of requested again.
pub(super) fn generic_catalog_icon_key(
    failed: &flamewm_integrations_linux::icons::IconKey,
    theme_generation: u64,
) -> Option<flamewm_integrations_linux::icons::IconKey> {
    use flamewm_integrations_linux::icons::{IconKey, IconLookupPurpose, IconRequest};
    let generic = IconKey::new(
        IconLookupPurpose::Semantic,
        IconRequest::name(GENERIC_CATALOG_ICON),
        failed.size,
        theme_generation,
        0,
    );
    (generic != *failed).then_some(generic)
}

impl<C: Connection> Wm<'_, C> {
    /// Submits a HIGH catalog-icon job; parks it on queue pressure. True when the service has stopped.
    pub(super) fn submit_catalog_icon(
        &mut self,
        client_id: Window,
        token: u64,
        job: flamewm_integrations_linux::icon_service::IconJob,
    ) -> bool {
        use flamewm_integrations_linux::icon_service::{IconSubmit, IconSubmitError};
        let key = job.key.clone();
        let submitted = self.icon_service.borrow().submit(job);
        match submitted {
            // Enqueued or coalesced onto a pending job: a completion will release the ticket.
            Ok(IconSubmit::Enqueued | IconSubmit::Coalesced) => false,
            Ok(IconSubmit::DroppedLow) => {
                // Never queued, so no completion will arrive for this request.
                forget_icon_requester(&mut self.icon_requests, &key, client_id, token);
                false
            }
            Err(IconSubmitError::HighQueueFull(job)) => {
                // Parked: the ticket stays until the job is resubmitted or discarded.
                if let Some((old_token, old_job)) =
                    retain_deferred_icon_job(&mut self.deferred_icon_jobs, client_id, token, job)
                {
                    forget_icon_requester(
                        &mut self.icon_requests,
                        &old_job.key,
                        client_id,
                        old_token,
                    );
                }
                false
            }
            Err(IconSubmitError::Stopped(_)) => {
                // A stopped service never completes anything.
                forget_icon_requester(&mut self.icon_requests, &key, client_id, token);
                true
            }
        }
    }

    /// Consume worker completions on the WM owner thread and retry retained
    /// HIGH jobs only after a wake, so queue pressure never causes polling.
    pub(super) fn drain_catalog_icon_results(&mut self) {
        let ready = self.icon_service.borrow_mut().drain_ready();
        for result in ready {
            let requesters = self.icon_requests.remove(&*result.key).unwrap_or_default();
            for (client_id, token) in requesters {
                let current = self.clients.get(&client_id).is_some_and(|client| {
                    icon_completion_matches(
                        client.icon_request_token,
                        client.catalog_icon_key.as_ref(),
                        token,
                        &result.key,
                    )
                });
                if !current {
                    continue;
                }
                let changed = match &result.result {
                    Ok(raster) => {
                        if let Some(client) = self.clients.get_mut(&client_id) {
                            client.icon = crate::decoration::cache::catalog_icon_image(raster);
                            client.icon_fallback = client
                                .icon
                                .is_none()
                                .then(|| "catalog-raster-invalid".to_owned());
                        }
                        true
                    }
                    // A failed or displaced job has no raster: show the generic glyph rather
                    // than leaving the pending placeholder up.
                    Err(_) => self.fall_back_to_generic_icon(client_id, token, &result.key),
                };
                if !changed {
                    continue;
                }
                // The cached scene keys the icon by presence only: a replacement of the same
                // presence would keep painting the previous raster unless it is rebuilt here.
                if let Some(runtime) = self.chrome_runtimes.get_mut(&client_id) {
                    runtime.invalidate();
                }
                self.mark_windows();
                let _ = self.paint_chrome(client_id);
            }
        }

        let deferred = std::mem::take(&mut self.deferred_icon_jobs);
        for (client_id, (token, job)) in deferred {
            let current = self.clients.get(&client_id).is_some_and(|client| {
                client.icon_request_token == token
                    && client.catalog_icon_key.as_ref() == Some(&job.key)
            });
            if !current {
                // The client moved on, so this job is discarded and its ticket released.
                forget_icon_requester(&mut self.icon_requests, &job.key, client_id, token);
                continue;
            }
            // A ticket already gone was answered by a completion above: nothing left to submit.
            let still_wanted = self
                .icon_requests
                .get(&job.key)
                .is_some_and(|requesters| requesters.contains(&(client_id, token)));
            if still_wanted {
                self.submit_catalog_icon(client_id, token, job);
            }
        }
    }

    /// Replaces a catalog icon whose job failed or was displaced with the generic glyph.
    /// Returns `true` when the icon changed now; `false` when the glyph is queued and its
    /// completion repaints the window.
    fn fall_back_to_generic_icon(
        &mut self,
        client_id: Window,
        token: u64,
        failed: &flamewm_integrations_linux::icons::IconKey,
    ) -> bool {
        use flamewm_integrations_linux::icon_service::{IconJob, IconPriority};

        let generation = self.icon_service.borrow().theme_generation();
        let Some(generic) = generic_catalog_icon_key(failed, generation) else {
            // Even the generic glyph failed: there is no icon left to show.
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.icon = None;
                client.icon_fallback = Some("catalog-icon-error".to_owned());
            }
            return true;
        };
        let cached = self.icon_service.borrow().cached(&generic);
        if let Some(Ok(raster)) = cached {
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.icon = crate::decoration::cache::catalog_icon_image(&raster);
                client.icon_fallback = Some("catalog-icon-generic".to_owned());
                client.catalog_icon_key = Some(generic);
            }
            return true;
        }
        if let Some(client) = self.clients.get_mut(&client_id) {
            client.icon = None;
            client.icon_fallback = Some("catalog-icon-generic-pending".to_owned());
            client.catalog_icon_key = Some(generic.clone());
        }
        self.icon_requests
            .entry(generic.clone())
            .or_default()
            .push((client_id, token));
        let job = IconJob {
            key: generic,
            priority: IconPriority::High,
        };
        if self.submit_catalog_icon(client_id, token, job) {
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.icon_fallback = Some("catalog-icon-service-stopped".to_owned());
            }
            return true;
        }
        false
    }

    pub(super) fn request_catalog_icon(&mut self, client_id: Window) {
        use flamewm_integrations_linux::icon_service::{IconJob, IconPriority};
        use flamewm_integrations_linux::icons::{
            IconKey, IconLookupPurpose, IconRequest, IconSize,
        };

        let Some((instance, class, token)) = self.clients.get(&client_id).map(|client| {
            (
                client.wm_instance.clone(),
                client.wm_class.clone(),
                client.icon_request_token,
            )
        }) else {
            return;
        };
        let identity = flamewm_applications::WindowApplicationIdentity::new(
            &*instance,
            &*class,
            String::new(),
        );
        let Some(icon_name) = self
            .catalog
            .find_by_window_identity(&identity)
            .map(|app| app.icon().to_owned())
        else {
            if let Some(client) = self.clients.get_mut(&client_id) {
                client.icon_fallback = Some("catalog-icon-not-found".to_owned());
            }
            return;
        };
        if icon_name.trim().is_empty() {
            return;
        }
        let edge = u32::from(crate::chrome::icon_slot_for(self.config.titlebar_height));
        let service = self.icon_service.borrow();
        let key = IconKey::new(
            IconLookupPurpose::Application,
            IconRequest::name(icon_name),
            IconSize::new(edge, edge),
            service.theme_generation(),
            0,
        );
        if let Some(client) = self.clients.get_mut(&client_id) {
            client.catalog_icon_key = Some(key.clone());
            client.icon_fallback = Some("catalog-icon-pending".to_owned());
        }
        let job = IconJob {
            key: key.clone(),
            priority: IconPriority::High,
        };
        if let Some(Ok(raster)) = service.cached(&key) {
            if let Some(client) = self.clients.get_mut(&client_id).filter(|client| {
                client.icon_request_token == token && client.catalog_icon_key.as_ref() == Some(&key)
            }) {
                client.icon = crate::decoration::cache::catalog_icon_image(&raster);
                client.icon_fallback = None;
            }
            return;
        }
        drop(service);
        self.icon_requests
            .entry(key)
            .or_default()
            .push((client_id, token));
        if self.submit_catalog_icon(client_id, token, job)
            && let Some(client) = self.clients.get_mut(&client_id)
        {
            client.icon_fallback = Some("catalog-icon-service-stopped".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_integrations_linux::icon_service::{IconJob, IconPriority};
    use flamewm_integrations_linux::icons::{IconKey, IconLookupPurpose, IconRequest, IconSize};

    fn key(name: &str) -> IconKey {
        IconKey::new(
            IconLookupPurpose::Application,
            IconRequest::name(name),
            IconSize::new(24, 24),
            7,
            0,
        )
    }

    fn high_job(name: &str) -> IconJob {
        IconJob {
            key: key(name),
            priority: IconPriority::High,
        }
    }

    #[test]
    fn forget_releases_one_ticket_then_the_empty_key() {
        let mut requests: HashMap<IconKey, Vec<(Window, u64)>> = HashMap::new();
        requests
            .entry(key("a"))
            .or_default()
            .extend([(1_u32, 10_u64), (2, 10), (1, 10)]);
        forget_icon_requester(&mut requests, &key("a"), 1, 10);
        assert_eq!(
            requests[&key("a")].len(),
            2,
            "one duplicate ticket released"
        );
        forget_icon_requester(&mut requests, &key("a"), 2, 10);
        forget_icon_requester(&mut requests, &key("a"), 1, 10);
        assert!(requests.is_empty(), "key dropped once no requester remains");
        forget_icon_requester(&mut requests, &key("a"), 1, 10);
        assert!(requests.is_empty(), "a missing ticket is a no-op");
    }

    #[test]
    fn forget_ignores_other_tokens_and_keys() {
        let mut requests: HashMap<IconKey, Vec<(Window, u64)>> = HashMap::new();
        requests.insert(key("a"), vec![(1_u32, 10_u64)]);
        forget_icon_requester(&mut requests, &key("a"), 1, 11);
        forget_icon_requester(&mut requests, &key("b"), 1, 10);
        assert_eq!(requests[&key("a")], vec![(1_u32, 10_u64)]);
    }

    #[test]
    fn replaced_deferred_job_is_returned_for_release() {
        let mut deferred = HashMap::new();
        assert!(retain_deferred_icon_job(&mut deferred, 5, 1, high_job("a")).is_none());
        let replaced = retain_deferred_icon_job(&mut deferred, 5, 2, high_job("b"))
            .map(|(token, job)| (token, job.key));
        assert_eq!(replaced, Some((1, key("a"))));
        assert_eq!(deferred.get(&5).map(|(token, _)| *token), Some(2));
    }

    #[test]
    fn generic_fallback_keeps_size_and_is_not_requested_again() {
        let failed = key("firefox");
        let generic = generic_catalog_icon_key(&failed, 9).expect("an app key falls back");
        assert_eq!(generic.purpose, IconLookupPurpose::Semantic);
        assert_eq!(generic.size, failed.size);
        assert_eq!(generic.theme_generation, 9);
        assert_eq!(
            generic_catalog_icon_key(&generic, 9),
            None,
            "a failing generic glyph is final"
        );
    }
}
