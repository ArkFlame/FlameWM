use super::*;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use rustix::fs::XattrFlags;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("flamewm-jobs-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }
    fn path(&self) -> &Path { &self.0 }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Restore traversal permissions a test may have removed before cleanup.
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn same_device_move_skips_the_count_and_copies_still_count() {
    let scratch = Scratch::new("needs-count");
    let src = scratch.path().join("src");
    let dst = scratch.path().join("dst");
    fs::create_dir_all(src.join("tree")).unwrap();
    fs::write(src.join("tree/f"), b"x").unwrap();
    fs::create_dir(&dst).unwrap();
    let sources = vec![src.join("tree")];
    // Both sit under one scratch directory, so they share a device: a move is a rename and needs no walk.
    assert!(!batch_needs_count(&sources, &dst, true));
    assert!(batch_needs_count(&sources, &dst, false));
    // A source or destination that cannot be stat'ed is not proven local, so it still counts.
    assert!(batch_needs_count(&[src.join("missing")], &dst, true));
    assert!(batch_needs_count(&sources, &scratch.path().join("absent"), true));
    // A folder that would merge into an entry already in the destination walks that tree.
    fs::create_dir_all(dst.join("tree")).unwrap();
    assert!(batch_needs_count(&sources, &dst, true));
}

fn staging_left(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".flamewm-part-")).count()
}

#[test]
fn nested_tree_copies_symlinks_without_following_and_counts_match() {
    let scratch = Scratch::new("tree");
    let src = scratch.path().join("a");
    fs::create_dir_all(src.join("b")).unwrap();
    fs::write(src.join("b/c.txt"), b"hello").unwrap();
    fs::set_permissions(src.join("b/c.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    symlink("b", src.join("link")).unwrap();
    symlink(".", src.join("loop")).unwrap();

    let cancel = CancellationToken::new();
    let totals = count_tree(&src, &cancel).unwrap();
    assert_eq!(totals, Totals { items: 5, bytes: 5, errors: 0 });

    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
        Conflict::KeepBoth, &cancel, &mut |_| {});
    assert_eq!((outcome.completed, outcome.failed), (1, 0), "{outcome:?}");
    let copied = dest_dir.join("a");
    assert_eq!(fs::read_link(copied.join("link")).unwrap(), PathBuf::from("b"));
    assert_eq!(fs::read_link(copied.join("loop")).unwrap(), PathBuf::from("."));
    assert_eq!(fs::read(copied.join("b/c.txt")).unwrap(), b"hello");
    assert_eq!(fs::metadata(copied.join("b/c.txt")).unwrap().mode() & 0o777, 0o640);
    assert_eq!(staging_left(&dest_dir), 0);
    assert_eq!(fs::read(src.join("b/c.txt")).unwrap(), b"hello");
}

#[test]
fn collision_policies_never_overwrite_unless_replace_is_chosen() {
    let scratch = Scratch::new("collide");
    let src = scratch.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("x"), b"new").unwrap();
    let cancel = CancellationToken::new();
    let source = vec![src.join("x")];

    let keep = scratch.path().join("keep");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("x"), b"old").unwrap();
    let outcome = transfer_batch_with(&source, &keep, false, Conflict::KeepBoth, &cancel, &mut |_| {});
    assert_eq!(outcome.completed, 1);
    assert_eq!(fs::read(keep.join("x")).unwrap(), b"old");
    assert_eq!(fs::read(keep.join("x (2)")).unwrap(), b"new");

    let skip = scratch.path().join("skip");
    fs::create_dir_all(&skip).unwrap();
    fs::write(skip.join("x"), b"old").unwrap();
    let outcome = transfer_batch_with(&source, &skip, false, Conflict::Skip, &cancel, &mut |_| {});
    assert_eq!((outcome.completed, outcome.skipped, outcome.failed), (0, 1, 0));
    assert_eq!(fs::read(skip.join("x")).unwrap(), b"old");

    let cancel_dir = scratch.path().join("cancel");
    fs::create_dir_all(&cancel_dir).unwrap();
    fs::write(cancel_dir.join("x"), b"old").unwrap();
    let outcome = transfer_batch_with(&source, &cancel_dir, false, Conflict::Cancel, &CancellationToken::new(), &mut |_| {});
    assert!(outcome.cancelled);
    assert_eq!(fs::read(cancel_dir.join("x")).unwrap(), b"old");
    assert_eq!(outcome.completed, 0);

    let replace = scratch.path().join("replace");
    fs::create_dir_all(&replace).unwrap();
    fs::write(replace.join("x"), b"old").unwrap();
    let outcome = transfer_batch_with(&source, &replace, false, Conflict::Replace, &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.completed, 1);
    assert_eq!(fs::read(replace.join("x")).unwrap(), b"new");
}

#[test]
fn plan_collision_merges_folders_and_applies_policy_only_to_files() {
    use EntryKind::{Dir, Leaf, Missing};
    assert_eq!(plan_collision(Dir, Dir, Conflict::Skip), Collision::Merge);
    assert_eq!(plan_collision(Dir, Dir, Conflict::Replace), Collision::Merge);
    assert_eq!(plan_collision(Dir, Dir, Conflict::KeepBoth), Collision::Merge);
    assert_eq!(plan_collision(Leaf, Leaf, Conflict::Replace), Collision::ReplaceFile);
    assert_eq!(plan_collision(Leaf, Leaf, Conflict::Skip), Collision::Skip);
    assert_eq!(plan_collision(Leaf, Leaf, Conflict::KeepBoth), Collision::KeepBoth);
    assert_eq!(plan_collision(Leaf, Leaf, Conflict::Cancel), Collision::Cancel);
    assert_eq!(plan_collision(Dir, Leaf, Conflict::Replace), Collision::TypeMismatch);
    assert_eq!(plan_collision(Leaf, Dir, Conflict::Replace), Collision::TypeMismatch);
    assert_eq!(plan_collision(Dir, Leaf, Conflict::Skip), Collision::Skip);
    assert_eq!(plan_collision(Leaf, Dir, Conflict::KeepBoth), Collision::KeepBoth);
    assert_eq!(plan_collision(Dir, Missing, Conflict::Replace), Collision::Place);
}

#[test]
fn copy_merges_folder_into_existing_folder_and_keeps_destination_only_entries() {
    let scratch = Scratch::new("merge-copy");
    let src = scratch.path().join("src/photos");
    fs::create_dir_all(src.join("2024/jan")).unwrap();
    fs::write(src.join("a.txt"), b"new-a").unwrap();
    fs::write(src.join("2024/jan/b.txt"), b"new-b").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("photos/2024/feb")).unwrap();
    fs::write(dest.join("photos/a.txt"), b"old-a").unwrap();
    fs::write(dest.join("photos/keep.txt"), b"keep").unwrap();
    fs::write(dest.join("photos/2024/feb/f.txt"), b"feb").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 0, "{outcome:?}");
    let merged = dest.join("photos");
    assert_eq!(fs::read(merged.join("a.txt")).unwrap(), b"new-a");
    assert_eq!(fs::read(merged.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(fs::read(merged.join("2024/feb/f.txt")).unwrap(), b"feb");
    assert_eq!(fs::read(merged.join("2024/jan/b.txt")).unwrap(), b"new-b");
    assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"new-a");
    assert_eq!(staging_left(&merged), 0);
}

#[test]
fn cancel_mid_merge_stops_and_leaves_no_partial_child() {
    let scratch = Scratch::new("merge-cancel");
    let src = scratch.path().join("src/album");
    fs::create_dir_all(&src).unwrap();
    for name in ["a.bin", "b.bin", "c.bin"] {
        fs::write(src.join(name), vec![7_u8; 4096]).unwrap();
    }
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("album")).unwrap();
    let cancel = CancellationToken::new();
    // The first written chunk cancels the job: the file in flight is discarded and no sibling starts.
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::KeepBoth,
        &cancel, &mut |_: u64| cancel.cancel());
    assert!(outcome.cancelled, "{outcome:?}");
    assert_eq!(fs::read_dir(dest.join("album")).unwrap().count(), 0, "no partial child may remain");
    assert_eq!(staging_left(&dest.join("album")), 0);
    assert_eq!(fs::read_dir(&src).unwrap().count(), 3, "copy leaves the source untouched");
}

#[test]
fn keep_both_inside_a_merged_folder_renames_only_the_conflicting_file() {
    let scratch = Scratch::new("merge-keep");
    let src = scratch.path().join("src/docs");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("x.txt"), b"new").unwrap();
    fs::write(src.join("y.txt"), b"fresh").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("docs")).unwrap();
    fs::write(dest.join("docs/x.txt"), b"old").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 0, "{outcome:?}");
    assert_eq!(fs::read(dest.join("docs/x.txt")).unwrap(), b"old");
    assert_eq!(fs::read(dest.join("docs/x.txt (2)")).unwrap(), b"new");
    assert_eq!(fs::read(dest.join("docs/y.txt")).unwrap(), b"fresh");
}

#[test]
fn folder_onto_file_under_replace_is_an_explicit_conflict_not_a_replace() {
    let scratch = Scratch::new("mismatch");
    let src = scratch.path().join("src/item");
    fs::create_dir_all(src.join("inner")).unwrap();
    fs::write(src.join("inner/x"), b"x").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("item"), b"file").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 1, "{outcome:?}");
    assert_eq!(fs::read(dest.join("item")).unwrap(), b"file");
    assert!(src.join("inner/x").exists());
    assert_eq!(staging_left(&dest), 0);
}

#[test]
fn move_merges_into_existing_folder_and_removes_emptied_source() {
    let scratch = Scratch::new("merge-move");
    let src = scratch.path().join("src/album");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("a.txt"), b"new-a").unwrap();
    fs::write(src.join("sub/b.txt"), b"b").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("album")).unwrap();
    fs::write(dest.join("album/a.txt"), b"old-a").unwrap();
    fs::write(dest.join("album/keep.txt"), b"keep").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, true, Conflict::Replace,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 0, "{outcome:?}");
    assert!(!src.exists(), "emptied source folder must be removed");
    assert_eq!(fs::read(dest.join("album/a.txt")).unwrap(), b"new-a");
    assert_eq!(fs::read(dest.join("album/keep.txt")).unwrap(), b"keep");
    assert_eq!(fs::read(dest.join("album/sub/b.txt")).unwrap(), b"b");
    assert_eq!(staging_left(&dest.join("album")), 0);
}

#[test]
fn merge_into_an_ancestor_of_the_source_is_refused_and_loses_nothing() {
    // Merging `r/x/x` into the existing `r/x` would write the child `x/f` over the source's own `f`
    // under Replace, so the outer `f` would be lost before it is read. Both the real path and a
    // symlinked alias of the destination must be refused, for copy and for move.
    let scratch = Scratch::new("merge-ancestor");
    let root = scratch.path().join("r");
    let src = root.join("x/x");
    fs::create_dir_all(src.join("x")).unwrap();
    fs::write(src.join("f"), b"outer").unwrap();
    fs::write(src.join("x/f"), b"inner").unwrap();
    let alias = scratch.path().join("alias");
    symlink(&root, &alias).unwrap();

    for (directory, move_it) in [(root.clone(), false), (alias.clone(), true)] {
        let outcome = transfer_batch_with(std::slice::from_ref(&src), &directory, move_it, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        assert_eq!(outcome.completed, 0, "{outcome:?}");
        assert!(outcome.failed > 0, "{outcome:?}");
        assert_eq!(outcome.unmoved, vec![src.clone()], "{outcome:?}");
        assert_eq!(fs::read(src.join("f")).unwrap(), b"outer");
        assert_eq!(fs::read(src.join("x/f")).unwrap(), b"inner");
        assert!(!root.join("x/f").exists(), "nothing may be written into the destination");
    }
}

#[test]
fn move_merge_skip_keeps_conflicting_source_and_its_folder() {
    let scratch = Scratch::new("merge-move-skip");
    let src = scratch.path().join("src/album");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), b"new-a").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("album")).unwrap();
    fs::write(dest.join("album/a.txt"), b"old-a").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, true, Conflict::Skip,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!((outcome.failed, outcome.skipped), (0, 1), "{outcome:?}");
    assert_eq!(fs::read(dest.join("album/a.txt")).unwrap(), b"old-a");
    assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"new-a");
}

#[test]
fn merge_never_follows_a_symlink_into_an_outside_tree() {
    let scratch = Scratch::new("merge-symlink");
    let outside = scratch.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret"), b"s").unwrap();
    let src = scratch.path().join("src/album");
    fs::create_dir_all(&src).unwrap();
    symlink(&outside, src.join("link")).unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir_all(dest.join("album")).unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest, false, Conflict::Replace,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 0, "{outcome:?}");
    assert_eq!(fs::read_link(dest.join("album/link")).unwrap(), outside);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn cancel_mid_copy_stops_and_removes_staging() {
    let scratch = Scratch::new("cancel");
    let src = scratch.path().join("big.bin");
    fs::write(&src, vec![7_u8; 1024 * 1024]).unwrap();
    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let mut report = |n: u64| { if n > 0 { trigger.cancel(); } };
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
        Conflict::KeepBoth, &cancel, &mut report);
    assert!(outcome.cancelled);
    assert_eq!(outcome.failed, 0);
    assert_eq!(outcome.completed, 0);
    assert!(!dest_dir.join("big.bin").exists());
    assert_eq!(staging_left(&dest_dir), 0);
    assert_eq!(fs::metadata(&src).unwrap().len(), 1024 * 1024);
}

#[test]
fn partial_failure_reports_error_and_keeps_good_items() {
    let scratch = Scratch::new("partial");
    let src = scratch.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("good"), b"ok").unwrap();
    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    let sources = vec![src.join("missing"), src.join("good")];
    let outcome = transfer_batch_with(&sources, &dest_dir, true, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!((outcome.completed, outcome.failed), (1, 1));
    assert_eq!(outcome.failed_sources, vec![src.join("missing")]);
    assert!(!dest_dir.join("missing").exists());
    assert_eq!(fs::read(dest_dir.join("good")).unwrap(), b"ok");
    assert!(!src.join("good").exists());
    assert_eq!(staging_left(&dest_dir), 0);
}

#[test]
fn unreadable_file_fails_cleanly_and_keeps_source() {
    let scratch = Scratch::new("unreadable");
    let src = scratch.path().join("secret");
    fs::write(&src, b"data").unwrap();
    fs::set_permissions(&src, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&src).is_ok() {
        // Privileged runs can read mode 000 files; the permission path is not exercisable.
        eprintln!("skipped: process can read mode 000 files");
        return;
    }
    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false,
        Conflict::KeepBoth, &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.failed, 1);
    assert!(!dest_dir.join("secret").exists());
    assert_eq!(staging_left(&dest_dir), 0);
    fs::set_permissions(&src, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(fs::read(&src).unwrap(), b"data");
}

#[test]
fn move_keeps_collision_and_undo_refuses_to_overwrite() {
    let scratch = Scratch::new("move");
    let src = scratch.path().join("src");
    let dst = scratch.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("a"), b"moving").unwrap();
    fs::write(dst.join("a"), b"existing").unwrap();
    let cancel = CancellationToken::new();
    let outcome = transfer_batch_with(&[src.join("a")], &dst, true, Conflict::KeepBoth, &cancel, &mut |_| {});
    assert_eq!(outcome.completed, 1);
    assert!(!src.join("a").exists());
    assert_eq!(fs::read(dst.join("a")).unwrap(), b"existing");
    assert_eq!(fs::read(dst.join("a (2)")).unwrap(), b"moving");

    let entry = outcome.undo[0].clone();
    fs::write(src.join("a"), b"reoccupied").unwrap();
    assert!(undo(&entry).is_err(), "undo must not overwrite a reoccupied source");
    assert_eq!(fs::read(dst.join("a (2)")).unwrap(), b"moving");
    fs::remove_file(src.join("a")).unwrap();
    undo(&entry).unwrap();
    assert_eq!(fs::read(src.join("a")).unwrap(), b"moving");
    assert!(!dst.join("a (2)").exists());
}

#[test]
fn unfinished_recheck_keeps_the_parked_original() {
    assert!(parked_unchanged(Ok(7), 7));
    assert!(!parked_unchanged(Ok(8), 7));
    // A cancelled re-walk checked nothing: it must not pass for an unchanged source.
    assert!(!parked_unchanged(Err(cancelled()), 7));
    assert!(!parked_unchanged(Err(io::Error::other("unreadable")), 7));
}

#[test]
fn copy_undo_trashes_and_redo_copies_again_with_bounded_history() {
    let scratch = Scratch::new("history");
    let src = scratch.path().join("src.txt");
    fs::write(&src, b"data").unwrap();
    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    // Stand-in for the Trash: moves the path aside and reports it restorable.
    let trash_dir = scratch.path().join("trash");
    fs::create_dir(&trash_dir).unwrap();
    let mut fake_trash = |path: &Path| -> io::Result<Undo> {
        let stored = trash_dir.join(path.file_name().unwrap());
        fs::rename(path, &stored)?;
        let id = FileId::of(&stored);
        Ok(Undo::Trashed {
            original: path.to_path_buf(),
            stored,
            info: trash_dir.join("info"),
            id,
        })
    };
    let report = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    let copy = dest_dir.join("src.txt");
    let copied = Undo::Copied { from: src.clone(), to: copy.clone(), id: FileId::of(&copy) };
    assert_eq!(report.undo, vec![copied]);

    let mut journal = Journal::default();
    journal.record(report.undo.clone());
    // Undo trashes the copy and keeps the original.
    let group = journal.take_last().unwrap();
    undo_with(&group[0], &mut fake_trash).unwrap();
    assert!(!copy.exists() && src.exists());
    journal.push_redo(group);
    // Redo copies it back from the source.
    let group = journal.take_redo().unwrap();
    let (next, _) = redo_with(&group[0], &mut fake_trash).unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"data");
    // The redo copy is a new object, so the entry carries its fresh identity.
    let copied = Undo::Copied { from: src.clone(), to: copy.clone(), id: FileId::of(&copy) };
    assert_eq!(next, copied);
    journal.push_undo(vec![next]);
    assert_eq!(journal.len(), 1);
    assert!(journal.take_redo().is_none());
    // A new operation drops the redo history; the undo stack is capped in operations.
    journal.push_redo(vec![Undo::Created { path: scratch.path().join("gone") }]);
    journal.record([Undo::Created { path: scratch.path().join("new") }]);
    assert!(journal.take_redo().is_none());
    for n in 0..MAX_UNDO + 10 {
        journal.record([Undo::Created { path: scratch.path().join(n.to_string()) }]);
    }
    assert_eq!(journal.len(), MAX_UNDO);
    assert_eq!(describe(&Undo::Copied { from: src, to: copy, id: None }), "copy src.txt");
}

#[test]
fn created_folder_undo_only_removes_empty_directories() {
    let scratch = Scratch::new("newfolder");
    let folder = scratch.path().join("New Folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("keep"), b"x").unwrap();
    assert!(undo(&Undo::Created { path: folder.clone() }).is_err());
    assert!(folder.join("keep").exists());
    fs::remove_file(folder.join("keep")).unwrap();
    undo(&Undo::Created { path: folder.clone() }).unwrap();
    assert!(!folder.exists());
}

#[test]
fn trashed_item_undo_restores_original_path() {
    let scratch = Scratch::new("trash");
    let stored = scratch.path().join("files/item");
    let info = scratch.path().join("info/item.trashinfo");
    let original = scratch.path().join("item");
    fs::create_dir_all(stored.parent().unwrap()).unwrap();
    fs::create_dir_all(info.parent().unwrap()).unwrap();
    fs::write(&stored, b"t").unwrap();
    fs::write(&info, b"[Trash Info]").unwrap();
    let trashed = Undo::Trashed {
        original: original.clone(),
        stored: stored.clone(),
        info: info.clone(),
        id: FileId::of(&stored),
    };
    undo(&trashed).unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"t");
    assert!(!stored.exists());
    assert!(!info.exists());
}

#[test]
fn undo_refuses_when_the_recorded_object_was_replaced() {
    let scratch = Scratch::new("idmismatch");
    let from = scratch.path().join("a.txt");
    let to = scratch.path().join("b.txt");
    let other = scratch.path().join("other.txt");
    fs::write(&from, b"first").unwrap();
    fs::rename(&from, &to).unwrap();
    let entry = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) };
    // Another program puts a different file at the recorded path.
    fs::write(&other, b"replacement, longer").unwrap();
    fs::rename(&other, &to).unwrap();
    let mut no_trash = |_: &Path| -> io::Result<Undo> {
        Err(io::Error::other("no trash in test"))
    };
    assert!(undo_with(&entry, &mut no_trash).is_err());
    assert_eq!(fs::read(&to).unwrap(), b"replacement, longer");
    assert!(!from.exists());
}

#[test]
fn undo_proceeds_on_matching_identity_and_redo_keeps_tracking_it() {
    let scratch = Scratch::new("idmatch");
    let from = scratch.path().join("a.txt");
    let to = scratch.path().join("b.txt");
    fs::write(&from, b"data").unwrap();
    fs::rename(&from, &to).unwrap();
    let entry = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) };
    let mut no_trash = |_: &Path| -> io::Result<Undo> {
        Err(io::Error::other("no trash in test"))
    };
    let (undone, _) = undo_with(&entry, &mut no_trash).unwrap();
    assert_eq!(fs::read(&from).unwrap(), b"data");
    assert!(!to.exists());
    let moved_back = Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&from) };
    assert_eq!(undone, moved_back);
    let (redone, _) = redo_with(&undone, &mut no_trash).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"data");
    assert_eq!(redone, Undo::Moved { from: from.clone(), to: to.clone(), id: FileId::of(&to) });
}

#[test]
fn cross_device_move_verifies_then_removes_source() {
    let shm = Path::new("/dev/shm");
    let scratch = Scratch::new("xdev");
    if !shm.is_dir() || fs::metadata(shm).unwrap().dev() == fs::metadata(scratch.path()).unwrap().dev() {
        eprintln!("skipped: no second filesystem available at /dev/shm");
        return;
    }
    let src = shm.join(format!("flamewm-jobs-xdev-{}", std::process::id()));
    let _ = fs::remove_dir_all(&src);
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/f"), b"cross").unwrap();
    let dest = scratch.path().join("moved");
    let result = move_publish(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
    let _ = fs::remove_dir_all(&src);
    result.unwrap();
    assert_eq!(fs::read(dest.join("sub/f")).unwrap(), b"cross");
}

#[test]
fn move_into_own_subtree_through_a_symlink_is_refused_and_keeps_source() {
    let scratch = Scratch::new("self-alias");
    let src = scratch.path().join("dir");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/f"), b"keep").unwrap();
    symlink(src.join("sub"), scratch.path().join("alias")).unwrap();
    // Lexically "alias/.." is the scratch root, but through the link it is `dir`: the target is inside the source.
    let dest = scratch.path().join("alias").join("..").join("dir");
    let result = move_publish(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
    assert!(result.is_err());
    assert_eq!(fs::read(src.join("sub/f")).unwrap(), b"keep");
}

fn leftover_staging(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".flamewm-")).count()
}

#[test]
fn cross_device_move_refuses_unremovable_child_before_copying() {
    if rustix::process::geteuid().as_raw() == 0 { return; }
    let scratch = Scratch::new("xdev-locked");
    let src = scratch.path().join("tree");
    let locked = src.join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(src.join("open.txt"), b"open").unwrap();
    fs::write(locked.join("f.txt"), b"stuck").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let dest_dir = scratch.path().join("dst");
    fs::create_dir(&dest_dir).unwrap();

    let result = cross_device_move(&src, &dest_dir.join("tree"), false, &CancellationToken::new(), &mut |_| {});
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let message = result.unwrap_err().to_string();
    assert!(message.contains("locked/f.txt"), "{message}");
    assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 0);
    assert_eq!(fs::read(locked.join("f.txt")).unwrap(), b"stuck");
    assert_eq!(fs::read(src.join("open.txt")).unwrap(), b"open");
}

#[test]
fn cross_device_move_refused_publish_restores_source() {
    let scratch = Scratch::new("xdev-restore");
    let src = scratch.path().join("a.txt");
    fs::write(&src, b"source").unwrap();
    let dest = scratch.path().join("taken.txt");
    fs::write(&dest, b"existing").unwrap();

    let result = cross_device_move(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
    assert!(result.is_err());
    assert_eq!(fs::read(&src).unwrap(), b"source");
    assert_eq!(fs::read(&dest).unwrap(), b"existing");
    assert_eq!(leftover_staging(scratch.path()), 0);
}

#[test]
fn move_whose_parked_removal_fails_is_journaled_and_names_the_parked_path() {
    let scratch = Scratch::new("xdev-warn");
    let src_dir = scratch.path().join("src");
    let dest_dir = scratch.path().join("dest");
    let src = src_dir.join("tree");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir(&dest_dir).unwrap();
    fs::write(src.join("sub/f"), b"kept").unwrap();

    FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
    FAIL_REMOVE.with(|flag| flag.set(true));
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
    FAIL_REMOVE.with(|flag| flag.set(false));

    let to = dest_dir.join("tree");
    let parked = fs::read_dir(&src_dir).unwrap().filter_map(Result::ok).map(|entry| entry.path())
        .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".flamewm-gone-"))
        .expect("the original is parked beside the source");
    assert_eq!(outcome.completed, 1, "{outcome:?}");
    assert!(outcome.unmoved.is_empty(), "a published move must leave the cut clipboard: {outcome:?}");
    assert_eq!(outcome.undo, vec![Undo::Moved { from: src.clone(), to: to.clone(), id: FileId::of(&to) }]);
    assert_eq!(outcome.warnings.len(), 1, "{outcome:?}");
    assert!(outcome.warnings[0].contains(&parked.display().to_string()), "{outcome:?}");
    assert!(outcome.message("Moved").contains(&parked.display().to_string()));
    assert_eq!(fs::read(to.join("sub/f")).unwrap(), b"kept");
    assert_eq!(fs::read(parked.join("sub/f")).unwrap(), b"kept");
    assert!(!src.exists());
}

#[test]
fn undo_of_a_cross_device_move_surfaces_the_parked_original_warning() {
    let scratch = Scratch::new("undo-warn");
    let src_dir = scratch.path().join("src");
    let dest_dir = scratch.path().join("dest");
    let src = src_dir.join("tree");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir(&dest_dir).unwrap();
    fs::write(src.join("sub/f"), b"kept").unwrap();
    let to = dest_dir.join("tree");

    FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.completed, 1, "{outcome:?}");
    FAIL_REMOVE.with(|flag| flag.set(true));
    let mut no_trash = |_: &Path| -> io::Result<Undo> { Err(io::Error::other("no trash in test")) };
    let applied = apply_group(&outcome.undo, true, &mut no_trash);
    FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
    FAIL_REMOVE.with(|flag| flag.set(false));

    let parked = fs::read_dir(&dest_dir).unwrap().filter_map(Result::ok).map(|entry| entry.path())
        .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".flamewm-gone-"))
        .expect("the reversed move leaves its parked original beside the destination");
    assert!(applied.error.is_none(), "{applied:?}");
    assert_eq!(applied.done.len(), 1, "{applied:?}");
    assert_eq!(applied.warnings.len(), 1, "{applied:?}");
    assert!(applied.warnings[0].contains(&parked.display().to_string()), "{applied:?}");
    assert_eq!(fs::read(src.join("sub/f")).unwrap(), b"kept");
    assert_eq!(fs::read(parked.join("sub/f")).unwrap(), b"kept");
    assert!(!to.exists());
}

#[test]
fn counting_reports_symlink_as_item_and_is_cancellable() {
    let scratch = Scratch::new("count");
    let dir = scratch.path().join("d");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("f"), b"12345").unwrap();
    symlink("/", dir.join("root")).unwrap();
    let cancel = CancellationToken::new();
    assert_eq!(count_tree(&dir, &cancel).unwrap(), Totals { items: 3, bytes: 5, errors: 0 });
    cancel.cancel();
    assert!(count_tree(&dir, &cancel).is_err());
}

#[test]
fn copy_chunk_is_bounded_and_power_of_two() {
    // An unmapped device number falls back to the unknown-device chunk.
    let chunk = chunk_for_device(u64::MAX);
    assert!((CHUNK_UNKNOWN..=CHUNK_ROTATIONAL).contains(&chunk));
    assert!(chunk.is_power_of_two());
    // A real scratch path resolves through sysfs or falls back, but never leaves the bounds.
    let scratch = Scratch::new("chunk");
    let chunk = copy_chunk(scratch.path(), scratch.path());
    assert!((CHUNK_UNKNOWN..=CHUNK_ROTATIONAL).contains(&chunk));
    assert!(chunk.is_power_of_two());
}

fn no_trash(_: &Path) -> io::Result<Undo> {
    Err(io::Error::other("no trash in test"))
}

#[test]
fn batch_is_one_journal_group_and_undo_reverts_every_item() {
    let scratch = Scratch::new("group");
    let src = scratch.path().join("src");
    let dest = scratch.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let sources: Vec<PathBuf> = (0..3).map(|n| {
        let path = src.join(format!("f{n}"));
        fs::write(&path, b"x").unwrap();
        path
    }).collect();
    let outcome = transfer_batch_with(&sources, &dest, true, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.completed, 3, "{outcome:?}");

    let mut journal = Journal::default();
    journal.record(outcome.undo);
    assert_eq!(journal.len(), 1, "a batch is one operation");
    let group = journal.take_last().unwrap();
    let undone = apply_group(&group, true, &mut no_trash);
    assert!(undone.error.is_none(), "{undone:?}");
    assert_eq!(undone.done.len(), 3);
    assert_eq!(undone.rest.len(), 0);
    assert!(sources.iter().all(|path| path.exists()));
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

    // Redo replays the same group forwards, so the batch moves again in one step.
    let redone = apply_group(&undone.done, false, &mut no_trash);
    assert!(redone.error.is_none(), "{redone:?}");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
    assert!(sources.iter().all(|path| !path.exists()));
}

#[test]
fn partial_undo_reverts_what_it_reached_and_keeps_the_rest_in_order() {
    let scratch = Scratch::new("partial-undo");
    let src = scratch.path().join("src");
    let dest = scratch.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let sources: Vec<PathBuf> = (0..3).map(|n| {
        let path = src.join(format!("f{n}"));
        fs::write(&path, b"x").unwrap();
        path
    }).collect();
    let outcome = transfer_batch_with(&sources, &dest, true, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!(outcome.completed, 3, "{outcome:?}");
    let recorded = outcome.undo.clone();

    // Another program rewrites f1 in the destination: its undo refuses, so undo stops there.
    fs::write(dest.join("f1"), b"replaced with a longer body").unwrap();
    let applied = apply_group(&recorded, true, &mut no_trash);
    assert!(applied.error.is_some());
    assert_eq!(applied.done.len(), 1, "only f2 was reversed");
    assert_eq!(applied.rest, recorded[..2].to_vec(), "f0 and f1 stay in recorded order");
    assert!(src.join("f2").exists());
    assert!(!src.join("f0").exists() && !src.join("f1").exists());
    assert!(dest.join("f0").exists() && dest.join("f1").exists());
}

#[test]
fn empty_operation_changes_nothing_in_the_journal() {
    let mut journal = Journal::default();
    journal.push_redo(vec![Undo::Created { path: PathBuf::from("/redo") }]);
    journal.record(std::iter::empty());
    assert_eq!(journal.len(), 0);
    assert!(journal.take_redo().is_some(), "an empty operation keeps the redo history");
}

#[test]
fn cancelled_batch_reports_every_unreached_source_as_unmoved() {
    let scratch = Scratch::new("unmoved-cancel");
    let src = scratch.path().join("src");
    fs::create_dir(&src).unwrap();
    let sources: Vec<PathBuf> = ["a", "b", "c"].iter().map(|name| src.join(name)).collect();
    for path in &sources {
        fs::write(path, vec![1_u8; 4096]).unwrap();
    }
    let dest = scratch.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    // The first written chunk cancels: `a` is cut short and `b` and `c` are never attempted.
    let outcome = transfer_batch_with(&sources, &dest, false, Conflict::KeepBoth, &cancel,
        &mut |_: u64| trigger.cancel());
    assert!(outcome.cancelled, "{outcome:?}");
    assert_eq!(outcome.completed, 0);
    assert_eq!(outcome.unmoved, sources, "nothing moved, so every source stays cut");
    assert_eq!(staging_left(&dest), 0);
}

#[test]
fn skipped_source_is_reported_unmoved_while_the_rest_moves() {
    let scratch = Scratch::new("unmoved-skip");
    let src = scratch.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("taken"), b"new").unwrap();
    fs::write(src.join("free"), b"new").unwrap();
    let dest = scratch.path().join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("taken"), b"old").unwrap();
    let sources = vec![src.join("taken"), src.join("free")];
    let outcome = transfer_batch_with(&sources, &dest, true, Conflict::Skip,
        &CancellationToken::new(), &mut |_| {});
    assert_eq!((outcome.completed, outcome.skipped), (1, 1), "{outcome:?}");
    assert_eq!(outcome.unmoved, vec![src.join("taken")]);
    assert!(src.join("taken").exists());
    assert!(!src.join("free").exists());
}

#[test]
fn cross_device_style_copy_keeps_extended_attributes() {
    let scratch = Scratch::new("xattr");
    let src = scratch.path().join("tagged.txt");
    fs::write(&src, b"tag").unwrap();
    if rustix::fs::lsetxattr(&src, "user.flamewm.test", b"kept", XattrFlags::empty()).is_err() {
        eprintln!("skipped: filesystem has no user extended attributes");
        return;
    }
    let kept = scratch.path().join("kept.txt");
    copy_tree(&src, &kept, &CancellationToken::new(), &mut |_| {}, CopyKind::MoveSource).unwrap();
    let mut value = [0_u8; 16];
    let len = rustix::fs::lgetxattr(&kept, "user.flamewm.test", &mut value[..]).unwrap();
    assert_eq!(&value[..len], b"kept");
}

#[test]
fn source_reached_through_a_symlinked_parent_is_already_in_its_folder() {
    let scratch = Scratch::new("alias-noop");
    let real = scratch.path().join("real");
    fs::create_dir_all(real.join("sub")).unwrap();
    fs::write(real.join("x"), b"keep").unwrap();
    fs::write(real.join("sub/y"), b"sub").unwrap();
    let alias = scratch.path().join("alias");
    symlink(&real, &alias).unwrap();
    let cancel = CancellationToken::new();

    // A move into the folder the file already lives in is a no-op, however the source path is typed.
    let outcome = transfer_batch_with(&[alias.join("x")], &real, true, Conflict::Replace, &cancel, &mut |_| {});
    assert_eq!((outcome.completed, outcome.failed, outcome.skipped), (0, 0, 0), "{outcome:?}");
    assert!(outcome.undo.is_empty() && outcome.unmoved.is_empty(), "{outcome:?}");
    assert_eq!(fs::read(real.join("x")).unwrap(), b"keep");

    // A folder moved through the alias is the same no-op: it is never merged into itself.
    let outcome = transfer_batch_with(&[alias.join("sub")], &real, true, Conflict::Replace, &cancel, &mut |_| {});
    assert_eq!((outcome.completed, outcome.failed), (0, 0), "{outcome:?}");
    assert_eq!(fs::read(real.join("sub/y")).unwrap(), b"sub");

    // A copy into its own folder stays a copy: Replace refuses to overwrite the source with itself.
    let outcome = transfer_batch_with(&[alias.join("x")], &real, false, Conflict::Replace, &cancel, &mut |_| {});
    assert_eq!(outcome.failed, 1, "{outcome:?}");
    assert_eq!(fs::read(real.join("x")).unwrap(), b"keep");

    // Keep-both names the copy beside the source, as it does for the real path.
    let outcome = transfer_batch_with(&[alias.join("x")], &real, false, Conflict::KeepBoth, &cancel, &mut |_| {});
    assert_eq!(outcome.completed, 1, "{outcome:?}");
    assert_eq!(fs::read(real.join("x (2)")).unwrap(), b"keep");
    assert_eq!(fs::read(real.join("x")).unwrap(), b"keep");
}

#[test]
fn cancel_mid_cross_device_move_keeps_the_source_and_leaves_no_staging() {
    let scratch = Scratch::new("xdev-cancel");
    let src_dir = scratch.path().join("src");
    let dest_dir = scratch.path().join("dest");
    let src = src_dir.join("tree");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir(&dest_dir).unwrap();
    fs::write(src.join("big.bin"), vec![3_u8; 1024 * 1024]).unwrap();
    fs::write(src.join("sub/small"), b"s").unwrap();

    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
    let outcome = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
        &cancel, &mut |_: u64| trigger.cancel());
    FORCE_CROSS_DEVICE.with(|flag| flag.set(false));

    assert!(outcome.cancelled, "{outcome:?}");
    assert_eq!(outcome.completed, 0, "{outcome:?}");
    assert_eq!(outcome.unmoved, vec![src.clone()], "{outcome:?}");
    assert!(outcome.undo.is_empty(), "{outcome:?}");
    assert_eq!(fs::read(src.join("big.bin")).unwrap(), vec![3_u8; 1024 * 1024]);
    assert_eq!(fs::read(src.join("sub/small")).unwrap(), b"s");
    assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 0, "no partial copy may remain");
    assert_eq!(leftover_staging(&src_dir), 0, "nothing parked beside the source");
}

#[test]
fn disk_full_mid_copy_or_move_keeps_the_source_and_leaves_no_partial() {
    let scratch = Scratch::new("enospc");
    let src = scratch.path().join("big.bin");
    fs::write(&src, vec![5_u8; 1024 * 1024]).unwrap();
    let dest_dir = scratch.path().join("dest");
    fs::create_dir(&dest_dir).unwrap();
    let cancel = CancellationToken::new();

    // The disk has room for a quarter megabyte: a plain copy and a cross-device move both run out part-way.
    DISK_FULL_AFTER.with(|limit| limit.set(Some(256 * 1024)));
    let copied = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, false, Conflict::KeepBoth,
        &cancel, &mut |_| {});
    FORCE_CROSS_DEVICE.with(|flag| flag.set(true));
    let moved = transfer_batch_with(std::slice::from_ref(&src), &dest_dir, true, Conflict::KeepBoth,
        &cancel, &mut |_| {});
    FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
    DISK_FULL_AFTER.with(|limit| limit.set(None));

    for outcome in [&copied, &moved] {
        assert_eq!((outcome.completed, outcome.failed), (0, 1), "{outcome:?}");
        assert!(outcome.undo.is_empty(), "{outcome:?}");
        assert_eq!(outcome.unmoved, vec![src.clone()], "{outcome:?}");
    }
    assert_eq!(fs::read(&src).unwrap(), vec![5_u8; 1024 * 1024], "the source keeps every byte");
    assert_eq!(fs::read_dir(&dest_dir).unwrap().count(), 0, "no partial copy may remain");
    assert_eq!(leftover_staging(scratch.path()), 0, "no staged or parked entry may remain");
}

#[test]
fn replace_move_overwrites_the_destination_and_is_not_journaled() {
    let scratch = Scratch::new("replace-move");
    let src = scratch.path().join("src");
    let dest = scratch.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();
    for forced in [false, true] {
        fs::write(src.join("a"), b"new").unwrap();
        fs::write(dest.join("a"), b"old").unwrap();
        FORCE_CROSS_DEVICE.with(|flag| flag.set(forced));
        let outcome = transfer_batch_with(&[src.join("a")], &dest, true, Conflict::Replace,
            &CancellationToken::new(), &mut |_| {});
        FORCE_CROSS_DEVICE.with(|flag| flag.set(false));
        assert_eq!((outcome.completed, outcome.failed), (1, 0), "forced={forced} {outcome:?}");
        assert_eq!(fs::read(dest.join("a")).unwrap(), b"new", "forced={forced}");
        assert!(!src.join("a").exists(), "forced={forced}");
        // The replaced file is gone for good, so reversing the move would only empty the folder: not journaled.
        assert!(outcome.undo.is_empty(), "forced={forced} {outcome:?}");
        assert_eq!(leftover_staging(&dest) + leftover_staging(&src), 0, "forced={forced}");
        fs::remove_file(dest.join("a")).unwrap();
    }
}

#[test]
fn undo_refuses_an_entry_without_a_recorded_identity() {
    let scratch = Scratch::new("no-id");
    let from = scratch.path().join("a");
    let to = scratch.path().join("b");
    fs::write(&to, b"data").unwrap();
    let entry = Undo::Moved { from: from.clone(), to: to.clone(), id: None };
    assert!(undo(&entry).is_err(), "an unidentified object must not be moved");
    assert_eq!(fs::read(&to).unwrap(), b"data");
    assert!(!from.exists());
}

#[test]
fn undo_of_a_trashed_item_refuses_when_its_trash_entry_was_replaced() {
    let scratch = Scratch::new("trash-id");
    let stored = scratch.path().join("files/item");
    let info = scratch.path().join("info/item.trashinfo");
    let original = scratch.path().join("item");
    fs::create_dir_all(stored.parent().unwrap()).unwrap();
    fs::create_dir_all(info.parent().unwrap()).unwrap();
    fs::write(&stored, b"t").unwrap();
    fs::write(&info, b"[Trash Info]").unwrap();
    let trashed = Undo::Trashed { original: original.clone(), stored: stored.clone(), info: info.clone(),
        id: FileId::of(&stored) };
    // Something else now sits in the trash entry's place.
    fs::remove_file(&stored).unwrap();
    fs::write(&stored, b"someone else's, longer").unwrap();
    assert!(undo(&trashed).is_err());
    assert!(!original.exists(), "the other file must not be restored as the trashed item");
    assert_eq!(fs::read(&stored).unwrap(), b"someone else's, longer");
    assert!(info.exists());
}

#[test]
fn source_is_never_hidden_before_its_copy_is_durable() {
    let scratch = Scratch::new("xdev-durable");
    let src = scratch.path().join("item.txt");
    fs::write(&src, b"only copy").unwrap();
    let dest = scratch.path().join("moved.txt");

    // The copy cannot be flushed, so it is never published and the source is never set aside.
    SYNC_FAILS.with(|flag| flag.set(true));
    let result = cross_device_move(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
    SYNC_FAILS.with(|flag| flag.set(false));

    assert!(result.is_err());
    assert_eq!(fs::read(&src).unwrap(), b"only copy");
    assert!(!dest.exists());
    assert_eq!(leftover_staging(scratch.path()), 0);
}

#[test]
fn plain_copy_reports_a_failed_flush_and_leaves_no_destination() {
    let scratch = Scratch::new("copy-flush");
    let src = scratch.path().join("a.txt");
    fs::write(&src, b"data").unwrap();
    let dest = scratch.path().join("b.txt");

    SYNC_FAILS.with(|flag| flag.set(true));
    let result = copy_publish(&src, &dest, false, &CancellationToken::new(), &mut |_| {});
    SYNC_FAILS.with(|flag| flag.set(false));

    assert!(result.is_err(), "a copy the disk refused to flush must not report success");
    assert!(!dest.exists());
    assert_eq!(leftover_staging(scratch.path()), 0);
    assert_eq!(fs::read(&src).unwrap(), b"data");
}

#[test]
fn a_reused_pid_does_not_own_an_entry_stamped_before_it_started() {
    use super::staging::owner_alive;
    // Pid 1 has run since boot, long after this 1970 stamp, so it cannot be the process that wrote the entry.
    assert!(!owner_alive(1, 1));
    assert!(owner_alive(std::process::id(), 1));
}

#[test]
fn parked_name_keeps_the_exact_original_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let scratch = Scratch::new("park-bytes");
    let original = scratch.path().join(OsStr::from_bytes(b"caf\xe9 (1).txt"));
    let parked = park_path(&original);
    assert_eq!(parked.parent(), original.parent());
    let name = parked.file_name().unwrap().as_bytes();
    assert!(name.starts_with(b".flamewm-park-"), "{name:?}");
    assert!(name.ends_with(b"caf\xe9 (1).txt"), "{name:?}");
}

#[test]
fn sweep_removes_dead_copies_and_restores_dead_parked_originals_without_deleting_them() {
    let scratch = Scratch::new("sweep");
    let dir = scratch.path();
    let dead = "4000000000"; // no process has this pid
    fs::write(dir.join(format!(".flamewm-part-{dead}-1-0-copy.txt")), b"partial").unwrap();
    fs::write(dir.join(format!(".flamewm-park-{dead}-1-1-orig.txt")), b"only parked").unwrap();
    fs::write(dir.join(format!(".flamewm-park-{dead}-1-2-taken.txt")), b"parked, name taken").unwrap();
    fs::write(dir.join("taken.txt"), b"new file").unwrap();
    let live = format!(".flamewm-part-{}-1-0-mine.txt", std::process::id());
    fs::write(dir.join(&live), b"in progress").unwrap();
    fs::write(dir.join(".flamewm-part-not-a-pid-x"), b"unrelated").unwrap();

    let warnings = sweep_dead_parts(dir);

    assert!(!dir.join(format!(".flamewm-part-{dead}-1-0-copy.txt")).exists());
    assert_eq!(fs::read(dir.join("orig.txt")).unwrap(), b"only parked");
    assert!(!dir.join(format!(".flamewm-park-{dead}-1-1-orig.txt")).exists());
    // A parked original whose name is taken stays hidden, is reported, and is never deleted.
    assert_eq!(fs::read(dir.join(format!(".flamewm-park-{dead}-1-2-taken.txt"))).unwrap(), b"parked, name taken");
    assert_eq!(fs::read(dir.join("taken.txt")).unwrap(), b"new file");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("taken.txt"), "{warnings:?}");
    assert_eq!(fs::read(dir.join(&live)).unwrap(), b"in progress");
    assert_eq!(fs::read(dir.join(".flamewm-part-not-a-pid-x")).unwrap(), b"unrelated");
}

#[test]
fn sweep_finishes_a_dead_purge_instead_of_restoring_it() {
    let scratch = Scratch::new("sweep-purge");
    let dir = scratch.path();
    // A purge is an original whose delete had started: a file, and a tree that a crash left half deleted.
    fs::write(dir.join(".flamewm-gone-4000000000-1-0-gone.txt"), b"verified").unwrap();
    fs::create_dir(dir.join(".flamewm-gone-4000000000-1-1-tree")).unwrap();
    fs::write(dir.join(".flamewm-gone-4000000000-1-1-tree/partial"), b"half").unwrap();

    let warnings = sweep_dead_parts(dir);

    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!dir.join("gone.txt").exists());
    assert!(!dir.join("tree").exists(), "a half-deleted tree must not be restored");
    assert!(!dir.join(".flamewm-gone-4000000000-1-1-tree").exists());
}

#[test]
fn purge_name_keeps_the_owner_tag_and_exact_original_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let scratch = Scratch::new("purge-bytes");
    let parked = park_path(&scratch.path().join(OsStr::from_bytes(b"caf\xe9 (1).txt")));
    let purge = purge_path(&parked);
    assert_eq!(purge.parent(), parked.parent());
    let name = purge.file_name().unwrap().as_bytes();
    assert!(name.starts_with(b".flamewm-gone-"), "{name:?}");
    assert!(name.ends_with(b"caf\xe9 (1).txt"), "{name:?}");
}

#[test]
fn transfer_batch_sweeps_a_dead_parked_original_in_its_source_folder() {
    let scratch = Scratch::new("sweep-batch");
    let src_dir = scratch.path().join("src");
    let dest_dir = scratch.path().join("dest");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dest_dir).unwrap();
    fs::write(src_dir.join(".flamewm-park-4000000000-1-0-left.txt"), b"left behind").unwrap();
    let source = src_dir.join("new.txt");
    fs::write(&source, b"new").unwrap();

    let outcome = transfer_batch_with(std::slice::from_ref(&source), &dest_dir, false, Conflict::KeepBoth,
        &CancellationToken::new(), &mut |_| {});

    assert_eq!(outcome.completed, 1, "{outcome:?}");
    assert!(outcome.warnings.is_empty(), "{outcome:?}");
    assert_eq!(fs::read(src_dir.join("left.txt")).unwrap(), b"left behind");
    assert_eq!(fs::read(dest_dir.join("new.txt")).unwrap(), b"new");
}
