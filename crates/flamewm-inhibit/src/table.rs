//! The held inhibitions as a pure table: the cookie and per-name policy, with no bus and no server.

/// Most inhibitions one bus name may hold at once.
pub(crate) const MAX_PER_OWNER: usize = 32;
/// Most inhibitions held at once across all bus names.
pub(crate) const MAX_TOTAL: usize = 256;

/// A new inhibition was refused because a limit is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LimitReached;

/// The held inhibitions. Pure, so the policy can be tested without a bus or a server.
#[derive(Debug)]
pub(crate) struct Table {
    entries: Vec<Entry>,
    last_cookie: u32,
}

#[derive(Debug)]
struct Entry {
    cookie: u32,
    owner: String,
}

impl Table {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            last_cookie: 0,
        }
    }

    /// Records an inhibition for `owner` and returns its cookie.
    pub(crate) fn add(&mut self, owner: &str) -> Result<u32, LimitReached> {
        if self.entries.len() >= MAX_TOTAL || self.held_by(owner) >= MAX_PER_OWNER {
            return Err(LimitReached);
        }
        let cookie = self.next_cookie();
        self.entries.push(Entry {
            cookie,
            owner: owner.to_owned(),
        });
        Ok(cookie)
    }

    /// The next cookie: nonzero, and not held by another entry. Zero stays reserved so a
    /// caller that never received a cookie cannot release one by accident.
    fn next_cookie(&mut self) -> u32 {
        loop {
            self.last_cookie = self.last_cookie.wrapping_add(1);
            let cookie = self.last_cookie;
            if cookie != 0 && self.entries.iter().all(|entry| entry.cookie != cookie) {
                return cookie;
            }
        }
    }

    /// Drops the inhibition with `cookie` when `owner` made it. Another caller's cookie is not
    /// released. Returns whether anything was dropped.
    pub(crate) fn remove(&mut self, owner: &str, cookie: u32) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.cookie != cookie || entry.owner.as_str() != owner);
        self.entries.len() != before
    }

    /// Drops every inhibition `owner` holds and returns how many there were.
    pub(crate) fn release_owner(&mut self, owner: &str) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.owner.as_str() != owner);
        before - self.entries.len()
    }

    fn held_by(&self, owner: &str) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.owner.as_str() == owner)
            .count()
    }

    pub(crate) fn is_held(&self) -> bool {
        !self.entries.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(index: usize) -> String {
        format!(":1.{index}")
    }

    #[test]
    fn cookies_are_nonzero_and_distinct() {
        let mut table = Table::new();
        let cookies: Vec<u32> = (0..3).map(|_| table.add(":1.5").unwrap()).collect();
        assert!(cookies.iter().all(|&cookie| cookie != 0));
        assert!(cookies[0] != cookies[1] && cookies[1] != cookies[2] && cookies[0] != cookies[2]);
    }

    #[test]
    fn cookie_counter_skips_zero_when_it_wraps() {
        let mut table = Table::new();
        table.last_cookie = u32::MAX;
        assert_eq!(table.add(":1.5"), Ok(1));
    }

    #[test]
    fn remove_needs_the_owner_and_the_cookie() {
        let mut table = Table::new();
        let cookie = table.add(":1.5").unwrap();
        assert!(!table.remove(":1.6", cookie));
        assert!(!table.remove(":1.5", cookie.wrapping_add(100)));
        assert!(table.remove(":1.5", cookie));
        assert!(!table.remove(":1.5", cookie));
        assert!(!table.is_held());
    }

    #[test]
    fn release_owner_drops_only_that_owner() {
        let mut table = Table::new();
        table.add(":1.5").unwrap();
        table.add(":1.5").unwrap();
        let other = table.add(":1.6").unwrap();
        assert_eq!(table.release_owner(":1.5"), 2);
        assert!(table.is_held());
        assert!(table.remove(":1.6", other));
    }

    #[test]
    fn a_departed_name_leaves_no_cookie_another_name_can_release() {
        let mut table = Table::new();
        let cookie = table.add(":1.5").unwrap();
        assert_eq!(table.release_owner(":1.5"), 1);
        assert!(!table.remove(":1.6", cookie));
        assert!(!table.is_held());
    }

    #[test]
    fn a_name_with_nothing_held_releases_nothing() {
        let mut table = Table::new();
        let cookie = table.add(":1.6").unwrap();
        assert_eq!(table.release_owner(":1.5"), 0);
        assert!(table.remove(":1.6", cookie));
    }

    #[test]
    fn a_name_is_limited_to_its_own_inhibitions() {
        let mut table = Table::new();
        for _ in 0..MAX_PER_OWNER {
            table.add(":1.5").unwrap();
        }
        assert_eq!(table.add(":1.5"), Err(LimitReached));
        assert!(table.add(":1.6").is_ok());
    }

    #[test]
    fn the_table_is_limited_across_names() {
        let mut table = Table::new();
        let names = MAX_TOTAL / MAX_PER_OWNER;
        for index in 0..names {
            for _ in 0..MAX_PER_OWNER {
                table.add(&owner(index)).unwrap();
            }
        }
        assert_eq!(table.entries.len(), MAX_TOTAL);
        assert_eq!(table.add(&owner(names)), Err(LimitReached));
        // Releasing one name frees room for another.
        table.release_owner(&owner(0));
        assert!(table.add(&owner(names)).is_ok());
    }

    #[test]
    fn clear_drops_every_entry() {
        let mut table = Table::new();
        table.add(":1.5").unwrap();
        table.add(":1.6").unwrap();
        table.clear();
        assert!(!table.is_held());
    }
}
