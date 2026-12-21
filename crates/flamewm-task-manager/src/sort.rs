//! Process ordering and search matching for the task-manager table.
//! This module owns the sort key and the case-folding comparison rules. The UI state in the crate
//! root only decides when the cached hit order is stale; no document, procfs or channel state lives
//! here.

use super::model;

/// Column the table is currently ordered by.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    Cpu,
    Memory,
    Pid,
    Name,
}

/// One process matches the search box: name, command or PID contains the (already lowercased)
/// query. A free function so `ensure_hits` can borrow `processes` and `hits` as disjoint fields.
pub(crate) fn process_matches(process: &model::Process, query: &str) -> bool {
    query.is_empty()
        || contains_folded(process.name.as_ref(), query)
        || contains_folded(process.command.as_ref(), query)
        || pid_contains(process.pid, query)
}
/// Substring test that ignores ASCII case, where `needle` is already lowercased. The search runs
/// on every process on every paint; doing it on bytes avoids the two `String` allocations that
/// `to_lowercase()` made per process. Non-ASCII text keeps the exact former behaviour.
pub(crate) fn contains_folded(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let (haystack, needle) = (haystack.as_bytes(), needle.as_bytes());
        return haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    haystack.to_lowercase().contains(needle)
}
/// Orders two names the way the former `to_lowercase()` keys did, without allocating
/// (`name` order is rebuilt after every sample and has to look at every process). Non-ASCII
/// names fold per char through `char::to_lowercase`, which is identical to `str::to_lowercase`
/// except for the context-dependent final sigma rule, so names containing `Σ` keep the `String`
/// comparison.
pub(crate) fn folded_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a
            .bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()));
    }
    if a.contains('Σ') || b.contains('Σ') {
        return a.to_lowercase().cmp(&b.to_lowercase());
    }
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
}
/// Matches a PID against `needle` by writing its decimal digits into a stack buffer, so the
/// search never allocates the `to_string()` of every process.
pub(crate) fn pid_contains(pid: u32, needle: &str) -> bool {
    let mut digits = [0_u8; 10];
    let mut start = digits.len();
    let mut value = pid;
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    std::str::from_utf8(&digits[start..])
        .unwrap_or_default()
        .contains(needle)
}
