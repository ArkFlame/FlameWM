# V18 queue (status: DISCOVERY|READY|WRITING|REVIEW|INTEGRATION|LANDED-UNBUILT|PARTIAL-UNBUILT|BLOCKED|NO-CHANGE-SOURCE-EVIDENCE)

| ID | Pri | Area | Owner | Status | Output |
|---|---|---|---|---|---|
| G01-G28 | P0 | gaming scout | native agent ac75bb2273aa40958 | DISCOVERY | docs/fusion/V18-scout-gaming.md |
| H01-H15, S01-S09 | P0/P1 | hover + Start menu scout | native agent aaa6aa5903b8b79f4 | DISCOVERY | docs/fusion/V18-scout-hover.md |
| W01-W10, E01-E10, T01-T05, A01-A05 | P1 | widgets, Explorer, terminal scout | native agent aa76434f72da6d6bb | DISCOVERY | docs/fusion/V18-scout-widgets.md |
| E01-E05 | P1 | Explorer live marquee (scout done, see V18-scout-explorer.md) | unassigned | READY | flamewm-explorer input.rs, lib.rs, projection.rs, main.rs |

Next: when a scout reports, assign a writer per confirmed finding (disjoint paths), then an independent reviewer.
