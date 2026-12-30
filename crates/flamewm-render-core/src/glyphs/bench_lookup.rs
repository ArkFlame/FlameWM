//! Variants of the per-character glyph cache lookup that text painting runs. `current` calls production
//! `Run::glyph`; every other variant holds the same masks and is checked to return the same allocation per character.

use super::*;
use std::collections::BTreeMap;
use std::hint::black_box;

mod harness {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/lib/bench.rs"
    ));
}

/// A cached mask with the LRU stamp production writes on every hit.
struct Slot {
    mask: Arc<GlyphMask>,
    used: u64,
}

impl Slot {
    fn hit(&mut self, tick: &mut u64) -> Arc<GlyphMask> {
        *tick += 1;
        self.used = *tick;
        Arc::clone(&self.mask)
    }
}

fn slot(mask: &Arc<GlyphMask>) -> Slot {
    Slot {
        mask: Arc::clone(mask),
        used: 0,
    }
}

trait Lookup {
    fn get(&mut self, c: char) -> Arc<GlyphMask>;
}

struct Current<'a, 'b>(&'a mut Run<'b>);

impl Lookup for Current<'_, '_> {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        self.0.glyph(c)
    }
}

/// The production key in std's default SipHash map.
struct SipMap {
    map: HashMap<GlyphKey, Slot>,
    style: RunKey,
    tick: u64,
}

impl Lookup for SipMap {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        self.map
            .get_mut(&(c, self.style))
            .expect("prefilled")
            .hit(&mut self.tick)
    }
}

/// Size and character packed into one word; assumes one language per table.
struct Packed {
    map: FastMap<u64, Slot>,
    px: u64,
    tick: u64,
}

impl Lookup for Packed {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        self.map
            .get_mut(&(self.px << 32 | u64::from(c)))
            .expect("prefilled")
            .hit(&mut self.tick)
    }
}

/// One character map per style, the style found by a short scan.
struct PerStyle {
    styles: Vec<(RunKey, FastMap<char, Slot>)>,
    style: RunKey,
    tick: u64,
}

impl Lookup for PerStyle {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        let style = self.style;
        let (_, map) = self
            .styles
            .iter_mut()
            .find(|(key, _)| *key == style)
            .expect("prefilled");
        map.get_mut(&c).expect("prefilled").hit(&mut self.tick)
    }
}

/// Direct array for ASCII, the production map for the rest.
struct AsciiArray {
    ascii: Vec<Option<Slot>>,
    rest: FastMap<GlyphKey, Slot>,
    style: RunKey,
    tick: u64,
}

impl Lookup for AsciiArray {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        let slot = if c.is_ascii() {
            self.ascii[c as usize].as_mut()
        } else {
            self.rest.get_mut(&(c, self.style))
        };
        slot.expect("prefilled").hit(&mut self.tick)
    }
}

/// The last answer kept in front of the map, for repeated characters.
struct LastHit {
    map: FastMap<GlyphKey, Slot>,
    last: Option<(char, Arc<GlyphMask>)>,
    style: RunKey,
    tick: u64,
}

impl Lookup for LastHit {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        if let Some((last, mask)) = &self.last
            && *last == c
        {
            return Arc::clone(mask);
        }
        let mask = self
            .map
            .get_mut(&(c, self.style))
            .expect("prefilled")
            .hit(&mut self.tick);
        self.last = Some((c, Arc::clone(&mask)));
        mask
    }
}

/// A 256-entry direct-mapped front table indexed by the low bits of the character.
struct Front {
    front: Vec<Option<(char, Arc<GlyphMask>)>>,
    map: FastMap<GlyphKey, Slot>,
    style: RunKey,
    tick: u64,
}

impl Lookup for Front {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        let at = c as usize & 255;
        if let Some((held, mask)) = &self.front[at]
            && *held == c
        {
            return Arc::clone(mask);
        }
        let mask = self
            .map
            .get_mut(&(c, self.style))
            .expect("prefilled")
            .hit(&mut self.tick);
        self.front[at] = Some((c, Arc::clone(&mask)));
        mask
    }
}

struct Sorted {
    keys: Vec<char>,
    slots: Vec<Slot>,
    tick: u64,
}

impl Lookup for Sorted {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        let at = self.keys.binary_search(&c).expect("prefilled");
        self.slots[at].hit(&mut self.tick)
    }
}

struct Tree {
    map: BTreeMap<char, Slot>,
    tick: u64,
}

impl Lookup for Tree {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        self.map.get_mut(&c).expect("prefilled").hit(&mut self.tick)
    }
}

struct Linear {
    entries: Vec<(char, Slot)>,
    tick: u64,
}

impl Lookup for Linear {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        self.entries
            .iter_mut()
            .find(|(held, _)| *held == c)
            .expect("prefilled")
            .1
            .hit(&mut self.tick)
    }
}

const OPEN_SLOTS: usize = 1024;

fn open_home(c: char) -> usize {
    (u32::from(c).wrapping_mul(0x9e37_79b1) >> 22) as usize
}

/// Open addressing with linear probing over a fixed power-of-two table.
struct Open {
    table: Vec<Option<(GlyphKey, Slot)>>,
    style: RunKey,
    tick: u64,
}

impl Open {
    fn insert(&mut self, c: char, mask: &Arc<GlyphMask>) {
        let mut at = open_home(c);
        while self.table[at].is_some() {
            at = (at + 1) % OPEN_SLOTS;
        }
        self.table[at] = Some(((c, self.style), slot(mask)));
    }
}

impl Lookup for Open {
    fn get(&mut self, c: char) -> Arc<GlyphMask> {
        let key = (c, self.style);
        let mut at = open_home(c);
        loop {
            match &mut self.table[at] {
                Some((held, slot)) if *held == key => return slot.hit(&mut self.tick),
                Some(_) => at = (at + 1) % OPEN_SLOTS,
                None => unreachable!("prefilled"),
            }
        }
    }
}

fn case(area: &str, name: &str, text: &[char], want: &[Arc<GlyphMask>], mut lookup: impl Lookup) {
    for (&c, mask) in text.iter().zip(want) {
        assert!(Arc::ptr_eq(&lookup.get(c), mask), "{name} {c:?}");
    }
    harness::bench(area, name, text.len(), || {
        for &c in black_box(text) {
            black_box(lookup.get(c));
        }
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_glyph_lookup() {
    let Some(style) = TextStyle::new(13.0, 1.0, None) else {
        return;
    };
    let resident: Vec<char> = ('!'..='~').chain(['é', ' ']).chain('─'..='╿').collect();
    let samples = [
        ("ascii", "   Compiling flamewm-terminal v0.0.22 (/work) "),
        ("mixed", "│ ├── café ─────── é └─ src/lib.rs │ "),
        ("repeat", "────────────────────────────────"),
    ];
    // `None` only when the host has no usable font: nothing to measure.
    with_run(&style, |run| {
        let key = run.style.key;
        let masks: Vec<(char, Arc<GlyphMask>)> =
            resident.iter().map(|&c| (c, run.glyph(c))).collect();
        let fast = || -> FastMap<GlyphKey, Slot> {
            masks.iter().map(|(c, m)| ((*c, key), slot(m))).collect()
        };
        for (sample, line) in samples {
            let area = format!("glyph_lookup_{sample}");
            let text: Vec<char> = line.chars().cycle().take(200).collect();
            let want: Vec<Arc<GlyphMask>> = text.iter().map(|&c| run.glyph(c)).collect();
            case(&area, "current", &text, &want, Current(&mut *run));
            case(
                &area,
                "siphash_map",
                &text,
                &want,
                SipMap {
                    map: masks.iter().map(|(c, m)| ((*c, key), slot(m))).collect(),
                    style: key,
                    tick: 0,
                },
            );
            case(
                &area,
                "packed_u64_key",
                &text,
                &want,
                Packed {
                    map: masks
                        .iter()
                        .map(|(c, m)| (u64::from(key.px) << 32 | u64::from(*c), slot(m)))
                        .collect(),
                    px: u64::from(key.px),
                    tick: 0,
                },
            );
            case(
                &area,
                "per_style_map",
                &text,
                &want,
                PerStyle {
                    styles: vec![(key, masks.iter().map(|(c, m)| (*c, slot(m))).collect())],
                    style: key,
                    tick: 0,
                },
            );
            let mut ascii: Vec<Option<Slot>> = (0..128).map(|_| None).collect();
            for (c, mask) in masks.iter().filter(|(c, _)| c.is_ascii()) {
                ascii[*c as usize] = Some(slot(mask));
            }
            case(
                &area,
                "ascii_array",
                &text,
                &want,
                AsciiArray {
                    ascii,
                    rest: fast(),
                    style: key,
                    tick: 0,
                },
            );
            case(
                &area,
                "last_hit_memo",
                &text,
                &want,
                LastHit {
                    map: fast(),
                    last: None,
                    style: key,
                    tick: 0,
                },
            );
            case(
                &area,
                "direct_mapped_front",
                &text,
                &want,
                Front {
                    front: vec![None; 256],
                    map: fast(),
                    style: key,
                    tick: 0,
                },
            );
            let tree: BTreeMap<char, Slot> = masks.iter().map(|(c, m)| (*c, slot(m))).collect();
            let mut keys = Vec::with_capacity(tree.len());
            let mut slots = Vec::with_capacity(tree.len());
            for (&c, held) in &tree {
                keys.push(c);
                slots.push(slot(&held.mask));
            }
            case(
                &area,
                "sorted_binary_search",
                &text,
                &want,
                Sorted {
                    keys,
                    slots,
                    tick: 0,
                },
            );
            case(
                &area,
                "btree_map",
                &text,
                &want,
                Tree { map: tree, tick: 0 },
            );
            case(
                &area,
                "linear_scan",
                &text,
                &want,
                Linear {
                    entries: masks.iter().map(|(c, m)| (*c, slot(m))).collect(),
                    tick: 0,
                },
            );
            let mut open = Open {
                table: (0..OPEN_SLOTS).map(|_| None).collect(),
                style: key,
                tick: 0,
            };
            for (c, mask) in &masks {
                open.insert(*c, mask);
            }
            case(&area, "open_addressing", &text, &want, open);
        }
    });
}
