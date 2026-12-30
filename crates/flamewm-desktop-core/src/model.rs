use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use flamewm_api::{FlameResult, OutputId};

use crate::atomic_file::io_error;
use crate::layout::{Cell, GridConfig};

/// Prefix of the converter's in-progress files. Temporary converter files are never
/// desktop icons; only the final atomic rename produces a visible entry.
pub const TEMP_CONVERT_PREFIX: &str = ".flamewm-convert-";

#[must_use]
pub fn is_temporary_convert_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|text| text.starts_with(TEMP_CONVERT_PREFIX))
}

/// Private scratch prefixes of `paste.rs` (`scratch_beside`): the in-progress copy and the parked
/// source of a cross-device move.
const TEMP_PASTE_PREFIXES: [&str; 2] = [".flamewm-paste-", ".flamewm-moving-"];

/// Any private in-progress file this crate or its callers publish by rename: converter output,
/// paste copy, parked move source. Never a desktop icon.
pub(crate) fn is_temporary_name(name: &std::ffi::OsStr) -> bool {
    is_temporary_convert_name(name)
        || name.to_str().is_some_and(|text| {
            TEMP_PASTE_PREFIXES
                .iter()
                .any(|prefix| text.starts_with(prefix))
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopItemKind {
    Directory,
    DesktopLauncher,
    File,
    Symlink,
    TrashPseudo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopItem {
    pub id: String,
    pub path: PathBuf,
    pub display_name: String,
    pub kind: DesktopItemKind,
    pub output: OutputId,
    pub cell: Cell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPosition {
    pub output: OutputId,
    pub cell: Cell,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DesktopModel {
    items: BTreeMap<String, DesktopItem>,
    positions: BTreeMap<PathBuf, StoredPosition>,
    hidden: bool,
}

impl DesktopModel {
    /// Visible items: empty while icons are hidden, so nothing draws or hit-tests them.
    /// The listing and stored positions are kept for showing them again.
    pub fn items(&self) -> impl Iterator<Item = &DesktopItem> {
        (!self.hidden)
            .then(|| self.items.values())
            .into_iter()
            .flatten()
    }

    /// Returns whether visibility changed.
    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        std::mem::replace(&mut self.hidden, hidden) != hidden
    }

    #[must_use]
    pub fn item_count(&self) -> usize {
        self.items().count()
    }

    #[must_use]
    pub fn positions(&self) -> &BTreeMap<PathBuf, StoredPosition> {
        &self.positions
    }

    pub fn set_position(&mut self, path: PathBuf, position: StoredPosition) {
        self.positions.insert(path, position);
    }

    pub fn migrate_rename(&mut self, old: &Path, new: &Path) {
        if let Some(position) = self.positions.remove(old) {
            self.positions.insert(new.to_path_buf(), position);
        }
    }

    pub fn rescan(
        &mut self,
        desktop_dir: &Path,
        default_output: &OutputId,
        grid: GridConfig,
    ) -> FlameResult<bool> {
        self.rescan_with_grids(
            desktop_dir,
            default_output,
            &BTreeMap::from([(default_output.clone(), grid)]),
            grid,
        )
    }

    pub fn rescan_with_grids(
        &mut self,
        desktop_dir: &Path,
        default_output: &OutputId,
        grids: &BTreeMap<OutputId, GridConfig>,
        fallback_grid: GridConfig,
    ) -> FlameResult<bool> {
        let mut entries = fs::read_dir(desktop_dir)
            .map_err(|error| io_error("read desktop directory", error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| io_error("read desktop entry", error))?;
        // Desktop listings omit dot-prefixed entries by default, including private
        // converter and paste files.
        entries.retain(|entry| !entry.file_name().as_bytes().starts_with(b"."));
        // Placement depends on name order, so sort. Skip the sort when the listing is already in
        // order, and compute each name key once instead of once per comparison.
        if !entries
            .windows(2)
            .all(|pair| pair[0].file_name() <= pair[1].file_name())
        {
            entries.sort_by_cached_key(std::fs::DirEntry::file_name);
        }

        let listing = entries
            .into_iter()
            .map(|entry| (entry.path(), entry))
            .collect();
        Ok(self.place_listing(
            desktop_dir,
            default_output,
            grids,
            fallback_grid,
            listing,
            // An entry that vanished between readdir and lstat must not abort the whole rescan.
            |entry| {
                let kind = classify(&entry).ok()?;
                Some((entry.file_name().to_string_lossy().into_owned(), kind))
            },
        ))
    }

    /// [`Self::rescan_with_grids`] over the listing already held, without touching the disk: for
    /// changes to stored positions only, such as an icon drop.
    pub fn reposition(
        &mut self,
        desktop_dir: &Path,
        default_output: &OutputId,
        grids: &BTreeMap<OutputId, GridConfig>,
        fallback_grid: GridConfig,
    ) -> bool {
        let mut listing = self
            .items
            .values()
            .map(|item| (item.path.clone(), (item.display_name.clone(), item.kind)))
            .collect::<Vec<_>>();
        // Items are keyed by id, which orders non-UTF-8 names differently from a scan.
        listing.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));
        self.place_listing(
            desktop_dir,
            default_output,
            grids,
            fallback_grid,
            listing,
            Some,
        )
    }

    /// Places `listing` (sorted by file name) from the stored positions. `describe` yields the
    /// display name and kind, or `None` to skip the entry. Returns whether anything changed.
    pub(crate) fn place_listing<E>(
        &mut self,
        desktop_dir: &Path,
        default_output: &OutputId,
        grids: &BTreeMap<OutputId, GridConfig>,
        fallback_grid: GridConfig,
        listing: Vec<(PathBuf, E)>,
        mut describe: impl FnMut(E) -> Option<(String, DesktopItemKind)>,
    ) -> bool {
        // Stored cells are reserved before any unstored entry is placed, so a
        // new entry never takes the cell of a stored entry that sorts after it.
        // `in_grid` holds the stored cells already inside the grid. An entry stored past the
        // grid edge (or a shrunken grid) is clamped onto the edge, and takes that cell only when
        // no in-grid entry holds it, so name order never displaces an in-grid entry.
        let mut reserved = BTreeMap::<OutputId, BTreeSet<Cell>>::new();
        let mut in_grid = BTreeMap::<OutputId, BTreeSet<Cell>>::new();
        for (path, _) in &listing {
            if let Some(position) = self.positions.get(path) {
                let output = migrated_output(&position.output, default_output);
                if let Some(grid) = grids.get(&output) {
                    let cell = grid.clamp_cell(position.cell);
                    if cell == position.cell {
                        in_grid.entry(output.clone()).or_default().insert(cell);
                    }
                    reserved.entry(output).or_default().insert(cell);
                }
            }
        }
        // Each output keeps a resume point for the free-cell search: cells are only ever added
        // while placing, so no cell before the cursor can become free again.
        let mut occupied = reserved
            .into_iter()
            .map(|(output, cells)| (output, (cells, FreeCursor::default())))
            .collect::<BTreeMap<_, _>>();
        let mut assigned = BTreeMap::<OutputId, BTreeSet<Cell>>::new();
        let mut rebuilt = BTreeMap::new();
        for (path, entry) in listing {
            let id = item_id(&path);
            let Some((name, kind)) = describe(entry) else {
                continue;
            };
            let position = if let Some(mut position) = self.positions.get(&path).cloned() {
                position.output = migrated_output(&position.output, default_output);
                if let Some(grid) = grids.get(&position.output) {
                    let wanted = grid.clamp_cell(position.cell);
                    let held_in_grid = wanted != position.cell
                        && in_grid
                            .get(&position.output)
                            .is_some_and(|cells| cells.contains(&wanted));
                    let output_assigned = assigned.entry(position.output.clone()).or_default();
                    position.cell = if !held_in_grid && output_assigned.insert(wanted) {
                        wanted
                    } else {
                        let (used, cursor) = occupied.entry(position.output.clone()).or_default();
                        let cell = first_free_from(used, *grid, cursor);
                        used.insert(cell);
                        output_assigned.insert(cell);
                        cell
                    };
                }
                position
            } else {
                let grid = grids.get(default_output).copied().unwrap_or(fallback_grid);
                let (cells, cursor) = occupied.entry(default_output.clone()).or_default();
                let cell = first_free_from(cells, grid, cursor);
                cells.insert(cell);
                assigned
                    .entry(default_output.clone())
                    .or_default()
                    .insert(cell);
                StoredPosition {
                    output: default_output.clone(),
                    cell,
                }
            };
            // Already in the grid, or the first-free overflow cell past it. Clamping again here
            // would fold an overflow entry onto the occupied last column.
            let cell = position.cell;
            // Rewrite the stored position only when it differs: an unchanged listing then costs no
            // path clone and no map node churn.
            let stored = StoredPosition {
                output: position.output.clone(),
                cell,
            };
            if self.positions.get(&path) != Some(&stored) {
                self.positions.insert(path.clone(), stored);
            }
            rebuilt.insert(
                id.clone(),
                DesktopItem {
                    id,
                    path,
                    display_name: name,
                    kind,
                    output: position.output,
                    cell,
                },
            );
        }

        // Keep the existing map (and its allocations) when the rebuild is equal: same contents, so
        // every caller sees the same model either way.
        let listing_changed = rebuilt != self.items;
        // Drop stored cells for entries this successful scan no longer lists, so deleted files stop
        // taking grid cells and stop growing the persisted state. Only paths directly under this
        // desktop directory are ours; positions for another parent belong to an earlier directory
        // and say nothing about this scan.
        let pruned = {
            let live = rebuilt
                .values()
                .map(|item| item.path.as_path())
                .collect::<HashSet<_>>();
            let stored = self.positions.len();
            self.positions.retain(|path, _| {
                path.parent() != Some(desktop_dir) || live.contains(path.as_path())
            });
            self.positions.len() != stored
        };
        if listing_changed {
            self.items = rebuilt;
        }
        listing_changed || pruned
    }

    pub fn reflow(&mut self, output: &OutputId, grid: GridConfig) {
        let mut occupied = BTreeSet::new();
        let mut cursor = FreeCursor::default();
        let paths = self
            .positions
            .iter()
            .filter_map(|(path, position)| (position.output == *output).then_some(path.clone()))
            .collect::<Vec<_>>();
        for path in paths {
            let next = first_free_from(&occupied, grid, &mut cursor);
            occupied.insert(next);
            if let Some(position) = self.positions.get_mut(&path) {
                position.cell = next;
            }
        }
        for item in self
            .items
            .values_mut()
            .filter(|item| item.output == *output)
        {
            if let Some(position) = self.positions.get(&item.path) {
                item.cell = position.cell;
            }
        }
    }
}

fn migrated_output(output: &OutputId, default_output: &OutputId) -> OutputId {
    if output.as_str() == "default" {
        default_output.clone()
    } else {
        output.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopDirResolver;

impl DesktopDirResolver {
    #[must_use]
    pub fn resolve(home: &Path, user_dirs: Option<&str>) -> PathBuf {
        let Some(text) = user_dirs else {
            return home.join("Desktop");
        };
        for raw in text.lines() {
            let line = raw.trim();
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let Some(value) = line.strip_prefix("XDG_DESKTOP_DIR=") else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            if let Some(suffix) = value.strip_prefix("$HOME") {
                return home.join(suffix.trim_start_matches('/'));
            }
            if let Some(suffix) = value.strip_prefix("${HOME}") {
                return home.join(suffix.trim_start_matches('/'));
            }
            let path = PathBuf::from(value);
            if path.is_absolute() {
                return path;
            }
        }
        home.join("Desktop")
    }
}

#[must_use]
pub fn first_free(occupied: &BTreeSet<Cell>, grid: GridConfig) -> Cell {
    first_free_from(occupied, grid, &mut FreeCursor::default())
}

/// Resume point of [`first_free_from`].
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FreeCursor {
    column: i32,
    row: i32,
    overflow: Option<i32>,
}

/// [`first_free`] that resumes where the previous call stopped, so placing `n` entries costs one
/// pass over the taken cells instead of `n` passes. Valid only while `occupied` grows and `grid`
/// stays the same for this `cursor`.
pub(crate) fn first_free_from(
    occupied: &BTreeSet<Cell>,
    grid: GridConfig,
    cursor: &mut FreeCursor,
) -> Cell {
    let columns = grid.columns.max(0);
    let rows = grid.rows.max(0);
    if rows > 0 {
        while cursor.column < columns {
            while cursor.row < rows {
                let cell = Cell::new(cursor.column, cursor.row);
                if !occupied.contains(&cell) {
                    return cell;
                }
                cursor.row += 1;
            }
            cursor.row = 0;
            cursor.column += 1;
        }
    }
    // Grid full: extend the desktop into the first column past the grid, row 0, and keep
    // the first free cell of that column run. `occupied` is finite, so this terminates.
    let found = (cursor.overflow.unwrap_or(columns)..=i32::MAX)
        .find(|column| !occupied.contains(&Cell::new(*column, 0)));
    cursor.overflow = found;
    found.map_or(Cell::new(0, 0), |column| Cell::new(column, 0))
}

/// Stable identity of a desktop entry. A UTF-8 path keeps its text. Any other path gets a
/// NUL-prefixed hex of its bytes: NUL cannot occur in a Linux path, so the two forms never
/// collide, and distinct byte paths stay distinct where `to_string_lossy` merged them.
fn item_id(path: &Path) -> String {
    match path.to_str() {
        Some(text) => text.to_owned(),
        None => format!(
            "\0{}",
            flamewm_api::format::hex(path.as_os_str().as_bytes())
        ),
    }
}

fn classify(entry: &fs::DirEntry) -> FlameResult<DesktopItemKind> {
    let file_type = entry
        .file_type()
        .map_err(|error| io_error("query desktop entry type", error))?;
    let path = entry.path();
    let is_desktop = is_desktop_entry_path(&path);
    if file_type.is_symlink() {
        // Desktop launchers are commonly links to system-installed entries. Follow the
        // link only to check its target type; retain the link path for file operations.
        // A link to a `.desktop` file is a launcher whatever its own name, so it never
        // reaches the plain-file opener, which would run the entry's `Exec` line unchecked.
        let targets_desktop = !is_desktop
            && fs::canonicalize(&path).is_ok_and(|target| is_desktop_entry_path(&target));
        let names_or_targets_desktop = is_desktop || targets_desktop;
        if names_or_targets_desktop && path.is_file() {
            return Ok(DesktopItemKind::DesktopLauncher);
        }
        return Ok(DesktopItemKind::Symlink);
    }
    if file_type.is_dir() {
        return Ok(DesktopItemKind::Directory);
    }
    if is_desktop {
        return Ok(DesktopItemKind::DesktopLauncher);
    }
    Ok(DesktopItemKind::File)
}

/// Whether `path` names a desktop entry by its extension.
#[must_use]
pub fn is_desktop_entry_path(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some("desktop")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atomic_file::unique_test_root;

    #[test]
    fn desktop_links_to_regular_files_are_launchers() {
        use std::os::unix::fs::symlink;

        let root = unique_test_root("flamewm-model-desktop-links");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("app"), "[Desktop Entry]\nType=Application\n").unwrap();
        fs::create_dir(root.join("folder")).unwrap();
        symlink("app", root.join("app.desktop")).unwrap();
        symlink("app", root.join("ordinary-link")).unwrap();
        fs::write(
            root.join("entry.desktop"),
            "[Desktop Entry]\nType=Application\n",
        )
        .unwrap();
        symlink("entry.desktop", root.join("renamed-link")).unwrap();
        symlink("folder", root.join("folder.desktop")).unwrap();
        symlink("missing", root.join("broken.desktop")).unwrap();
        let kinds: BTreeMap<_, _> = fs::read_dir(&root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), classify(&entry).unwrap())
            })
            .collect();
        for name in ["app.desktop", "renamed-link"] {
            assert_eq!(
                kinds.get(std::ffi::OsStr::new(name)),
                Some(&DesktopItemKind::DesktopLauncher),
                "{name}"
            );
        }
        for name in ["ordinary-link", "folder.desktop", "broken.desktop"] {
            assert_eq!(
                kinds.get(std::ffi::OsStr::new(name)),
                Some(&DesktopItemKind::Symlink)
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rescan_never_places_unstored_entry_on_a_stored_cell() {
        let root = unique_test_root("flamewm-model-free-cell");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // "alpha" sorts before "zed": the old single pass gave alpha the free cell
        // (0,0) before zed's stored cell was reserved, so both shared it.
        fs::write(root.join("alpha"), b"").unwrap();
        fs::write(root.join("zed"), b"").unwrap();
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 1280, 800), 100);
        let output = OutputId::new("default");
        let zed = Cell::new(0, 0);
        let mut model = DesktopModel::default();
        model.set_position(
            root.join("zed"),
            StoredPosition {
                output: output.clone(),
                cell: zed,
            },
        );
        model.rescan(&root, &output, grid).unwrap();
        let alpha_cell = model
            .items()
            .find(|item| item.display_name == "alpha")
            .map(|item| item.cell)
            .unwrap();
        let zed_cell = model
            .items()
            .find(|item| item.display_name == "zed")
            .map(|item| item.cell)
            .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(zed_cell, zed);
        assert_ne!(alpha_cell, zed);
    }

    #[test]
    fn rescan_hides_dot_prefixed_entries_by_default() {
        let root = unique_test_root("flamewm-model-hidden-dotfiles");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("visible"), b"").unwrap();
        fs::write(root.join(".hidden"), b"").unwrap();
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 1280, 800), 100);
        let output = OutputId::new("default");
        let mut model = DesktopModel::default();
        model.rescan(&root, &output, grid).unwrap();
        let names: Vec<_> = model
            .items()
            .map(|item| item.display_name.as_str())
            .collect();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(names, ["visible"]);
    }

    #[test]
    fn hidden_icons_expose_no_items_and_come_back() {
        let mut model = DesktopModel::default();
        let item = DesktopItem {
            id: "a".to_owned(),
            path: PathBuf::from("/d/a"),
            display_name: "a".to_owned(),
            kind: DesktopItemKind::File,
            output: OutputId::new("out"),
            cell: Cell { column: 0, row: 0 },
        };
        model.items.insert(item.id.clone(), item);
        assert!(model.set_hidden(true));
        assert!(!model.set_hidden(true));
        assert_eq!((model.items().count(), model.item_count()), (0, 0));
        assert!(model.set_hidden(false));
        assert_eq!(model.item_count(), 1);
    }

    #[test]
    fn rescan_keeps_distinct_non_utf8_names_as_distinct_items() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let root = unique_test_root("flamewm-model-non-utf8");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // Both names lossy-decode to "a\u{FFFD}"; the filesystem may reject them, so skip then.
        let first = root.join(OsString::from_vec(b"a\xff".to_vec()));
        let second = root.join(OsString::from_vec(b"a\xfe".to_vec()));
        if fs::write(&first, b"").is_err() || fs::write(&second, b"").is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 1280, 800), 100);
        let output = OutputId::new("default");
        let mut model = DesktopModel::default();
        model.rescan(&root, &output, grid).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(model.items().count(), 2);
        let ids = model
            .items()
            .map(|item| item.id.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn reposition_matches_a_rescan_of_an_unchanged_directory() {
        let root = unique_test_root("flamewm-model-reposition");
        fs::create_dir_all(&root).unwrap();
        let odd = std::ffi::OsStr::from_bytes(b"b\xff");
        for name in [std::ffi::OsStr::new("a"), odd, "c".as_ref(), "d".as_ref()] {
            fs::write(root.join(name), b"").unwrap();
        }
        let output = OutputId::new("eDP-1");
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 1920, 1080), 100);
        let grids = BTreeMap::from([(output.clone(), grid)]);
        let mut model = DesktopModel::default();
        model
            .rescan_with_grids(&root, &output, &grids, grid)
            .unwrap();
        // A collision, a past-edge cell, an offline output and a stale path.
        for (name, target, cell) in [
            ("d", "eDP-1", Cell::new(0, 0)),
            ("c", "eDP-1", Cell::new(999, 999)),
            ("a", "HDMI-1", Cell::new(2, 2)),
            ("gone", "eDP-1", Cell::new(3, 3)),
        ] {
            model.set_position(
                root.join(name),
                StoredPosition {
                    output: OutputId::new(target),
                    cell,
                },
            );
        }
        let mut rescanned = model.clone();
        let changed = rescanned
            .rescan_with_grids(&root, &output, &grids, grid)
            .unwrap();
        assert_eq!(model.reposition(&root, &output, &grids, grid), changed);
        assert_eq!(model, rescanned);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rescan_overflow_entry_past_full_grid_keeps_its_own_cell() {
        let root = unique_test_root("flamewm-model-overflow-cell");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(root.join(name), b"").unwrap();
        }
        // 192x96 work area at the 96 px cell: exactly two cells, so "c" overflows.
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 192, 96), 100);
        assert_eq!((grid.columns, grid.rows), (2, 1));
        let output = OutputId::new("default");
        let mut model = DesktopModel::default();
        model.rescan(&root, &output, grid).unwrap();
        let mut cells: Vec<Cell> = model.items().map(|item| item.cell).collect();
        let _ = fs::remove_dir_all(&root);
        cells.sort();
        cells.dedup();
        assert_eq!(cells.len(), 3, "overflow entry must not share a cell");
    }

    #[test]
    fn rescan_clamped_entry_never_displaces_an_in_grid_entry() {
        let root = unique_test_root("flamewm-model-clamp-yields");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // "alpha" sorts first but is stored past the 2-column grid edge; it clamps to (1,0),
        // which "zed" holds in-grid. zed must keep its cell and alpha takes the free (0,0).
        fs::write(root.join("alpha"), b"").unwrap();
        fs::write(root.join("zed"), b"").unwrap();
        let grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 192, 96), 100);
        assert_eq!((grid.columns, grid.rows), (2, 1));
        let output = OutputId::new("default");
        let mut model = DesktopModel::default();
        model.set_position(
            root.join("alpha"),
            StoredPosition {
                output: output.clone(),
                cell: Cell::new(2, 0),
            },
        );
        model.set_position(
            root.join("zed"),
            StoredPosition {
                output: output.clone(),
                cell: Cell::new(1, 0),
            },
        );
        model.rescan(&root, &output, grid).unwrap();
        let cell_of = |name: &str| {
            model
                .items()
                .find(|item| item.display_name == name)
                .map(|item| item.cell)
                .unwrap()
        };
        let zed_cell = cell_of("zed");
        let alpha_cell = cell_of("alpha");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(zed_cell, Cell::new(1, 0));
        assert_eq!(alpha_cell, Cell::new(0, 0));
    }

    #[test]
    fn per_output_rescan_preserves_offline_identity_and_clamps_on_reconnect() {
        let root = unique_test_root("flamewm-model-output-layout");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("left-file"), b"").unwrap();
        fs::write(root.join("right-file"), b"").unwrap();
        let left = OutputId::new("DP-1");
        let right = OutputId::new("HDMI-1");
        let left_grid = GridConfig::compute(flamewm_api::Rect::new(0, 0, 960, 640), 100);
        let right_grid = GridConfig::compute(flamewm_api::Rect::new(960, 0, 2400, 1440), 100);
        let mut model = DesktopModel::default();
        model.set_position(
            root.join("left-file"),
            StoredPosition {
                output: left.clone(),
                cell: Cell::new(3, 2),
            },
        );
        model.set_position(
            root.join("right-file"),
            StoredPosition {
                output: right.clone(),
                cell: Cell::new(23, 14),
            },
        );
        model
            .rescan_with_grids(
                &root,
                &left,
                &BTreeMap::from([(left.clone(), left_grid), (right.clone(), right_grid)]),
                left_grid,
            )
            .unwrap();

        let right_position = model.positions()[&root.join("right-file")].clone();
        assert_eq!(right_position.output, right);
        assert_eq!(right_position.cell, Cell::new(23, 14));

        model
            .rescan_with_grids(
                &root,
                &left,
                &BTreeMap::from([(left.clone(), left_grid)]),
                left_grid,
            )
            .unwrap();
        assert_eq!(model.positions()[&root.join("right-file")], right_position);
        assert_eq!(
            model
                .items()
                .find(|item| item.display_name == "right-file")
                .unwrap()
                .output,
            right
        );

        model
            .rescan_with_grids(
                &root,
                &left,
                &BTreeMap::from([(left.clone(), left_grid), (right.clone(), right_grid)]),
                left_grid,
            )
            .unwrap();
        assert_eq!(model.positions()[&root.join("right-file")], right_position);

        let smaller_right = GridConfig::compute(flamewm_api::Rect::new(960, 0, 1920, 1080), 100);
        model
            .rescan_with_grids(
                &root,
                &left,
                &BTreeMap::from([(left.clone(), left_grid), (right.clone(), smaller_right)]),
                left_grid,
            )
            .unwrap();
        assert_eq!(
            model.positions()[&root.join("right-file")],
            StoredPosition {
                output: right,
                cell: Cell::new(19, 10),
            }
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_dir_expands_only_home_forms_without_shell_evaluation() {
        let home = Path::new("/home/juan");
        assert_eq!(
            DesktopDirResolver::resolve(home, Some("XDG_DESKTOP_DIR=\"$HOME/My Desktop\"")),
            PathBuf::from("/home/juan/My Desktop")
        );
        assert_eq!(
            DesktopDirResolver::resolve(home, Some("XDG_DESKTOP_DIR=\"$(touch /tmp/nope)\"")),
            PathBuf::from("/home/juan/Desktop")
        );
    }
}

#[cfg(test)]
mod first_free_tests {
    use super::*;
    use flamewm_api::Rect;

    #[test]
    fn first_free_extends_past_a_full_grid_without_overlap() {
        let grid = GridConfig::compute(Rect::new(0, 0, 400, 200), 100);
        let mut occupied = BTreeSet::new();
        for column in 0..grid.columns {
            for row in 0..grid.rows {
                occupied.insert(Cell::new(column, row));
            }
        }
        let cell = first_free(&occupied, grid);
        assert_eq!(cell, Cell::new(grid.columns, 0));
        assert!(!occupied.contains(&cell));
    }

    #[test]
    fn first_free_handles_zero_sized_grid_without_panic() {
        let grid = GridConfig {
            work_area: Rect::new(0, 0, 0, 0),
            scale_percent: 100,
            entry_scale_percent: 100,
            cell_width: 0,
            cell_height: 0,
            columns: 0,
            rows: 0,
        };
        let mut occupied = BTreeSet::new();
        assert_eq!(first_free(&occupied, grid), Cell::new(0, 0));
        occupied.insert(Cell::new(0, 0));
        assert_eq!(first_free(&occupied, grid), Cell::new(1, 0));
    }
}
