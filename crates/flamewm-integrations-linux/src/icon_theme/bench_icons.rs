//! In-process benchmarks of themed icon lookup and `index.theme` parsing.

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}
use harness::bench;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::hint::black_box;
use std::path::{Path, PathBuf};

use super::file_index::IconFileBuilder;
use super::{IconLookupIndex, IconThemeIndex};

const SIZES: [u32; 6] = [16, 22, 32, 48, 64, 128];

fn theme_text(extra_dirs: usize) -> String {
    let names: Vec<String> = SIZES
        .iter()
        .map(|size| format!("{size}x{size}/apps"))
        .chain((0..extra_dirs).map(|index| format!("extra{index}/apps")))
        .collect();
    let mut text = format!(
        "[Icon Theme]\nName=Bench\nDirectories={}\n",
        names.join(",")
    );
    for (index, name) in names.iter().enumerate() {
        let size = SIZES[index % SIZES.len()];
        text.push_str(&format!("[{name}]\nSize={size}\nType=Threshold\n"));
    }
    text
}

fn lookup_index(icons: usize) -> IconLookupIndex {
    let theme = IconThemeIndex::parse("Bench", &theme_text(0));
    let mut files = IconFileBuilder::default();
    for (rank, size) in SIZES.iter().enumerate() {
        let rel = format!("{size}x{size}/apps");
        let dir = PathBuf::from("/bench/icons/Bench").join(&rel);
        for icon in 0..icons {
            let name = format!("icon-{icon}.png");
            files.push(0, rank, Path::new(&rel), &dir, OsStr::new(&name));
        }
    }
    IconLookupIndex::new_full(
        Vec::new(),
        vec!["Bench".to_owned(), "hicolor".to_owned()],
        HashMap::from([("Bench".to_owned(), Some(theme))]),
        HashMap::new(),
        files.finish(),
        HashMap::new(),
        Vec::new(),
        Vec::new(),
        0,
    )
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_lookup() {
    for scale in [200, 5000] {
        let index = lookup_index(scale);
        let name = format!("icon-{}", scale / 2);
        let explicit = format!("{name}.png");
        bench("icon_lookup", "current_memo_hit", scale, || {
            black_box(index.candidates(black_box(&name), 48));
        });
        bench("icon_lookup", "unmemoized", scale, || {
            black_box(index.lookup(black_box(&name), 48));
        });
        bench("icon_lookup", "unmemoized_extension", scale, || {
            black_box(index.lookup(black_box(&explicit), 48));
        });
        bench("icon_lookup", "miss", scale, || {
            black_box(index.lookup(black_box("no-such-icon"), 48));
        });
        let names: Vec<String> = (0..scale).map(|icon| format!("icon-{icon}")).collect();
        let mut next = 0;
        bench("icon_lookup", "rotating_names", scale, || {
            next = (next + 1) % names.len();
            black_box(index.candidates(&names[next], 48));
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_theme_index_parse() {
    for scale in [20, 600] {
        let text = theme_text(scale);
        bench("theme_index_parse", "current_full", scale, || {
            black_box(IconThemeIndex::parse("Bench", black_box(&text)));
        });
        bench("theme_index_parse", "inherits_only", scale, || {
            black_box(IconThemeIndex::parse_inherits(
                "Bench",
                black_box(text.as_bytes()),
            ));
        });
    }
}

// ---- icon_cache10: warm icon requests, production `IconLookupIndex::candidates`. ----

type Paths = std::sync::Arc<[PathBuf]>;

const WANTED: usize = 64;
const PX: u32 = 48;

fn run_cache(
    scale: usize,
    name: &str,
    index: &IconLookupIndex,
    names: &[String],
    mut get: impl FnMut(&str, u32) -> Paths,
) {
    for wanted in names {
        assert_eq!(
            &get(wanted, PX)[..],
            &index.lookup(wanted, PX).0[..],
            "{name}"
        );
    }
    bench("icon_cache10", name, scale, || {
        for wanted in names {
            black_box(get(black_box(wanted), PX));
        }
    });
}

fn hash_of(name: &str, px: u32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    px.hash(&mut hasher);
    hasher.finish()
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_cache_variants() {
    use std::collections::{BTreeMap, hash_map::DefaultHasher};
    use std::hash::BuildHasherDefault;
    use std::sync::{Arc, Mutex, RwLock};

    for scale in [200, 5000] {
        let index = lookup_index(scale);
        let names: Vec<String> = (0..WANTED)
            .map(|wanted| format!("icon-{}", wanted * scale / WANTED))
            .collect();
        let resolved: Vec<Paths> = names
            .iter()
            .map(|name| Arc::from(index.lookup(name, PX).0))
            .collect();
        let pairs = || names.iter().cloned().zip(resolved.iter().cloned());

        run_cache(scale, "current", &index, &names, |name, px| {
            index.candidates(name, px)
        });
        run_cache(scale, "uncached", &index, &names, |name, px| {
            Arc::from(index.lookup(name, px).0)
        });

        let owned_key = Mutex::new(
            pairs()
                .map(|(name, paths)| ((name, PX), paths))
                .collect::<HashMap<_, _>>(),
        );
        run_cache(scale, "hash_owned_tuple_key", &index, &names, |name, px| {
            Arc::clone(&owned_key.lock().expect("lock")[&(name.to_owned(), px)])
        });

        let by_name = Mutex::new(
            pairs()
                .map(|(name, paths)| (name, vec![(PX, paths)]))
                .collect::<HashMap<_, _>>(),
        );
        run_cache(scale, "hash_name_then_sizes", &index, &names, |name, px| {
            let cache = by_name.lock().expect("lock");
            let sizes = &cache[name];
            Arc::clone(&sizes.iter().find(|size| size.0 == px).expect("size").1)
        });

        let by_size = Mutex::new(HashMap::from([(PX, pairs().collect::<HashMap<_, _>>())]));
        run_cache(scale, "hash_size_then_name", &index, &names, |name, px| {
            Arc::clone(&by_size.lock().expect("lock")[&px][name])
        });

        let tree = Mutex::new(BTreeMap::from([(PX, pairs().collect::<BTreeMap<_, _>>())]));
        run_cache(scale, "btree_size_then_name", &index, &names, |name, px| {
            Arc::clone(&tree.lock().expect("lock")[&px][name])
        });

        let mut flat: Vec<(String, u32, Paths)> =
            pairs().map(|(name, paths)| (name, PX, paths)).collect();
        flat.sort_by(|l, r| (&l.0, l.1).cmp(&(&r.0, r.1)));
        let sorted = Mutex::new(flat.clone());
        run_cache(
            scale,
            "sorted_vec_binary_search",
            &index,
            &names,
            |name, px| {
                let cache = sorted.lock().expect("lock");
                let at = cache
                    .binary_search_by(|entry| (entry.0.as_str(), entry.1).cmp(&(name, px)))
                    .expect("cached");
                Arc::clone(&cache[at].2)
            },
        );

        let linear = Mutex::new(flat.clone());
        run_cache(scale, "linear_vec", &index, &names, |name, px| {
            let cache = linear.lock().expect("lock");
            let entry = cache
                .iter()
                .find(|entry| entry.1 == px && entry.0 == name)
                .expect("cached");
            Arc::clone(&entry.2)
        });

        // Verifies the stored name, so a hash collision cannot return another icon.
        let prehashed = Mutex::new(
            flat.iter()
                .map(|entry| (hash_of(&entry.0, entry.1), entry.clone()))
                .collect::<HashMap<u64, (String, u32, Paths)>>(),
        );
        run_cache(
            scale,
            "prehashed_u64",
            &index,
            &names,
            |name, px| match prehashed.lock().expect("lock").get(&hash_of(name, px)) {
                Some(entry) if entry.0 == name && entry.1 == px => Arc::clone(&entry.2),
                _ => Arc::from(index.lookup(name, px).0),
            },
        );

        let fixed_state =
            Mutex::new(
                pairs().collect::<HashMap<String, Paths, BuildHasherDefault<DefaultHasher>>>(),
            );
        run_cache(scale, "hash_fixed_seed", &index, &names, |name, _| {
            Arc::clone(&fixed_state.lock().expect("lock")[name])
        });

        let shared_read = RwLock::new(pairs().collect::<HashMap<_, _>>());
        run_cache(scale, "rwlock_hash", &index, &names, |name, _| {
            Arc::clone(&shared_read.read().expect("lock")[name])
        });

        let mut lru = super::lru::BoundedLru::<String, Paths>::new(2048);
        for (name, paths) in pairs() {
            lru.insert(name, paths);
        }
        let lru = Mutex::new(lru);
        run_cache(scale, "bounded_lru", &index, &names, |name, _| {
            Arc::clone(
                lru.lock()
                    .expect("lock")
                    .get(&name.to_owned())
                    .expect("cached"),
            )
        });

        let backing = pairs().collect::<HashMap<_, _>>();
        let mut last: Option<(String, Paths)> = None;
        run_cache(scale, "last_hit_then_hash", &index, &names, |name, _| {
            if let Some((cached, paths)) = &last
                && cached == name
            {
                return Arc::clone(paths);
            }
            let paths = Arc::clone(&backing[name]);
            last = Some((name.to_owned(), Arc::clone(&paths)));
            paths
        });
    }
}

#[test]
#[ignore = "benchmark"]
fn bench_icon_lookup_variants() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    for scale in [200, 5000] {
        let index = lookup_index(scale);
        let name = format!("icon-{}", scale / 2);
        let expected: Paths = Arc::from(index.lookup(&name, PX).0);
        let names: Vec<String> = (0..scale).map(|icon| format!("icon-{icon}")).collect();
        let resolved = |wanted: &String| -> (String, Paths) {
            (wanted.clone(), Arc::from(index.lookup(wanted, PX).0))
        };
        let hashed: HashMap<String, Paths> = names.iter().map(resolved).collect();
        let tree: BTreeMap<String, Paths> = names.iter().map(resolved).collect();
        let sorted: Vec<(String, Paths)> = tree
            .iter()
            .map(|(key, paths)| (key.clone(), Arc::clone(paths)))
            .collect();
        macro_rules! lookup {
            ($variant:expr, $body:expr) => {{
                assert_eq!($body[..], expected[..], "{}", $variant);
                bench("icon_lookup", $variant, scale, || {
                    black_box($body);
                });
            }};
        }
        lookup!(
            "prebuilt_hashmap",
            Arc::clone(&hashed[black_box(name.as_str())])
        );
        lookup!(
            "prebuilt_btreemap",
            Arc::clone(&tree[black_box(name.as_str())])
        );
        lookup!("sorted_binary_search", {
            let at = sorted
                .binary_search_by(|entry| entry.0.as_str().cmp(black_box(name.as_str())))
                .expect("cached");
            Arc::clone(&sorted[at].1)
        });
        lookup!(
            "memo_copied_to_vec",
            index.candidates(black_box(&name), PX).to_vec()
        );
        lookup!(
            "lookup_into_arc",
            Paths::from(index.lookup(black_box(&name), PX).0)
        );
    }
}

/// The header lists and per-directory tables `IconThemeIndex::parse` derives from its sections.
fn build_theme<'a>(
    name: &str,
    header: Option<&HashMap<String, String>>,
    mut section: impl FnMut(&str) -> Option<&'a HashMap<String, String>>,
) -> IconThemeIndex {
    use super::index::{parse_dir, split_list};
    let list = |key: &str| {
        split_list(
            header
                .and_then(|map| map.get(key))
                .map_or("", String::as_str),
        )
    };
    let directories = list("Directories");
    let mut theme = IconThemeIndex {
        name: name.to_owned(),
        inherits: list("Inherits"),
        ..IconThemeIndex::default()
    };
    for dir in &directories {
        let entry = section(dir).map(parse_dir);
        if let Some(entry) = &entry {
            theme.dirs.insert(dir.clone(), entry.clone());
        }
        theme.dir_entries.push(entry);
    }
    for dir in list("ScaledDirectories") {
        if theme.dirs.contains_key(&dir) {
            continue;
        }
        let Some(found) = section(&dir) else {
            continue;
        };
        let mut entry = parse_dir(found);
        if entry.scale == 1 {
            entry.scale = 2;
        }
        theme.dirs.insert(dir, entry);
    }
    theme.directories = directories;
    theme
}

type Section = HashMap<String, String>;

/// Calls `header` for each section title and `pair` for each key inside a named section.
fn scan_theme<'a>(
    lines: impl Iterator<Item = &'a str>,
    mut visit: impl FnMut(&'a str, Option<(&'a str, &'a str)>),
) {
    let mut current = "";
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current = line[1..line.len() - 1].trim();
            visit(current, None);
        } else if !current.is_empty()
            && let Some((key, value)) = line.split_once('=')
        {
            visit(current, Some((key.trim(), value.trim())));
        }
    }
}

fn add_pair(section: &mut Section, pair: Option<(&str, &str)>) {
    if let Some((key, value)) = pair {
        section.insert(key.to_owned(), value.to_owned());
    }
}

fn parse_hashed<'a>(lines: impl Iterator<Item = &'a str>, capacity: usize) -> IconThemeIndex {
    let mut sections: HashMap<&str, Section> = HashMap::with_capacity(capacity);
    scan_theme(lines, |title, pair| {
        add_pair(sections.entry(title).or_default(), pair);
    });
    build_theme("Bench", sections.get("Icon Theme"), |dir| sections.get(dir))
}

/// Sections kept in file order, with repeated titles merged by a sort.
fn parse_sorted_vec(text: &str) -> IconThemeIndex {
    let mut blocks: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    scan_theme(text.lines(), |title, pair| match pair {
        None => blocks.push((title, Vec::new())),
        Some(pair) => {
            if let Some(block) = blocks.last_mut() {
                block.1.push(pair);
            }
        }
    });
    blocks.sort_by(|l, r| l.0.cmp(r.0));
    let sections: Vec<(&str, Section)> = blocks
        .chunk_by(|l, r| l.0 == r.0)
        .map(|group| {
            let mut section = Section::new();
            for pair in group.iter().flat_map(|block| &block.1) {
                add_pair(&mut section, Some(*pair));
            }
            (group[0].0, section)
        })
        .collect();
    let find = |wanted: &str| {
        sections
            .binary_search_by(|entry| entry.0.cmp(wanted))
            .ok()
            .map(|at| &sections[at].1)
    };
    build_theme("Bench", find("Icon Theme"), find)
}

fn assert_same_theme(got: &IconThemeIndex, want: &IconThemeIndex, variant: &str) {
    assert_eq!(got.name, want.name, "{variant}");
    assert_eq!(got.inherits, want.inherits, "{variant}");
    assert_eq!(got.directories, want.directories, "{variant}");
    assert_eq!(got.dirs, want.dirs, "{variant}");
    assert_eq!(got.dir_entries, want.dir_entries, "{variant}");
}

#[test]
#[ignore = "benchmark"]
fn bench_theme_index_parse_variants() {
    use std::collections::BTreeMap;

    for scale in [20, 600] {
        let text = theme_text(scale);
        let expected = IconThemeIndex::parse("Bench", &text);
        macro_rules! parse {
            ($variant:expr, $body:expr) => {{
                assert_same_theme(&$body, &expected, $variant);
                bench("theme_index_parse", $variant, scale, || {
                    black_box($body);
                });
            }};
        }
        parse!("borrowed_titles", parse_hashed(black_box(&text).lines(), 0));
        parse!(
            "presized_sections",
            parse_hashed(black_box(&text).lines(), scale + SIZES.len() + 1)
        );
        parse!(
            "split_newline",
            parse_hashed(black_box(&text).split('\n'), 0)
        );
        parse!(
            "split_inclusive",
            parse_hashed(black_box(&text).split_inclusive('\n'), 0)
        );
        parse!("btree_sections", {
            let mut sections: BTreeMap<&str, Section> = BTreeMap::new();
            scan_theme(black_box(&text).lines(), |title, pair| {
                add_pair(sections.entry(title).or_default(), pair);
            });
            build_theme("Bench", sections.get("Icon Theme"), |dir| sections.get(dir))
        });
        parse!("sorted_vec_sections", parse_sorted_vec(black_box(&text)));
        parse!("validated_utf8_bytes", {
            let bytes = black_box(text.as_bytes());
            IconThemeIndex::parse("Bench", std::str::from_utf8(bytes).expect("utf8"))
        });
        parse!("cached_clone", black_box(&expected).clone());
    }
}
