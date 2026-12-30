// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn reference(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(query)
}

#[test]
fn fast_ranges_match_unicode_lowercase() {
    for c in ('\0'..='\x7f').chain('Ѐ'..='ӿ') {
        assert_eq!(lower(c).unwrap().to_string(), c.to_string().to_lowercase());
    }
    assert_eq!(lower('Σ'), None);
    assert_eq!(lower('İ'), None);
}

#[test]
fn scan_agrees_with_whole_string_lowercase() {
    for text in [
        "",
        "aAaB",
        "ЁЛКА и ёж",
        "Ищем ТЕКСТ",
        "Ος",
        "ΟΣ",
        "ΟΣΑ",
        "ΟΣ\u{301}Α",
        "ΟΣ\u{301}",
        "aΣ's",
        "AΣΣ",
        "İSTANBUL",
        "Aİ",
        "Aİİ",
        "KĲ Üß",
        "𐐀",
        "👩‍💻 مرحبا שלום",
        "中文 ＡＢＣ",
    ] {
        let folded = text.to_lowercase();
        let boundaries: Vec<_> = folded
            .char_indices()
            .map(|(i, _)| i)
            .chain([folded.len()])
            .collect();
        for &start in &boundaries {
            for &end in boundaries.iter().filter(|&&i| i >= start) {
                let hit = &folded[start..end];
                assert!(contains(text, hit), "{text:?} {hit:?}");
            }
        }
        for query in [
            "ς", "σ", "οσ", "ος", "i", "i\u{307}", "is", "aii", "а", "a", "🎉",
        ] {
            assert_eq!(
                contains(text, query),
                reference(text, query),
                "{text:?} {query:?}"
            );
        }
    }
}

#[test]
fn long_fields_keep_context_and_trailing_hits() {
    for size in [61, 62, 63, 64, 256, 4096] {
        let prefix = "A".repeat(size);
        for (suffix, query) in [("B", "ab"), ("Σ", "aς"), ("ΣΑ", "aσα"), ("İ", "ai\u{307}")]
        {
            let text = format!("{prefix}{suffix}");
            assert!(contains(&text, query));
            assert_eq!(contains(&text, "aσ"), reference(&text, "aσ"));
        }
    }
}

#[test]
fn repeated_prefixes_fall_back_without_losing_late_hits() {
    for letter in ["a", "ж", "🍐"] {
        let text = format!("{}Z", letter.repeat(256));
        for suffix in ["z", "y"] {
            let query = format!("{}{suffix}", letter.repeat(127));
            assert!(scan(&text, &query).is_none());
            assert_eq!(contains(&text, &query), reference(&text, &query));
        }
    }
}

// rustc --edition 2024 -O --test crates/desktop/src/model/dialog_search.rs
// Run the resulting test executable with --ignored --nocapture --test-threads=1.
// Each query replaces the preceding one, forcing a scan of all eligible rows.
// This measures the predicate, excluding UI work and query normalization.
#[test]
#[ignore = "paired timings for 10,000 synthetic dialog titles and previews"]
fn repeated_dialog_search() {
    use std::{hint::black_box, time::Instant};

    const ROWS: usize = 10_000;
    for (name, examples, queries) in [
        (
            "ru",
            [
                ("Студия", "Увидимся у северного входа?"),
                ("Книжный клуб", "Тогда до встречи!"),
                ("Поход выходного дня", "Захвачу термос. Какой чай взять?"),
                ("Мастерская", "Я сохраню маршрут и карту."),
            ],
            ["сту", "клуб", "термос", "чай", "ёж"],
        ),
        (
            "en",
            [
                ("Studio", "Meet at the north entrance?"),
                ("Book club", "See you soon!"),
                (
                    "Weekend hike",
                    "I'll bring a flask. What tea shall we take?",
                ),
                ("Workshop", "I'll save the route and the map."),
            ],
            ["stu", "club", "flask", "tea", "hedgehog"],
        ),
        (
            "mixed",
            [
                ("Студия 👩‍💻", "مرحبا! Need the map?"),
                ("Book club", "中文 שלום مرحبا"),
                ("Поход выходного дня", "İstanbul, ΟΣΑ and 東京"),
                ("Εργαστήρι", "Я сохраню маршрут и карту. 🌿"),
            ],
            ["👩‍💻", "ма", "שלום", "i\u{307}s", "ος"],
        ),
    ] {
        let rows: Vec<_> = (0..ROWS)
            .map(|i| {
                let (title, preview) = examples[i % examples.len()];
                (format!("{title} {i}"), preview.to_owned())
            })
            .collect();
        let sweep = |hits: &mut Vec<usize>, matches: &mut dyn FnMut(&str, &str) -> bool| {
            hits.clear();
            for (n, query) in queries.iter().enumerate() {
                for (i, (title, preview)) in rows.iter().enumerate() {
                    if matches(title, query) || matches(preview, query) {
                        hits.push(n * ROWS + i);
                    }
                }
            }
            black_box(hits);
        };

        let mut expected = Vec::with_capacity(ROWS * queries.len());
        let mut actual = Vec::with_capacity(expected.capacity());
        let (mut old_strings, mut new_strings) = (0, 0);
        sweep(&mut expected, &mut |text, query| {
            old_strings += 1;
            reference(text, query)
        });
        sweep(&mut actual, &mut |text, query| {
            scan(text, query).unwrap_or_else(|| {
                new_strings += 1;
                reference(text, query)
            })
        });
        assert_eq!(actual, expected);
        assert!(new_strings < old_strings);
        if name != "mixed" {
            assert_eq!(new_strings, 0);
        }

        // Keep all timed samples, alternating the order to limit drift.
        let mut samples = [Vec::new(), Vec::new()];
        for _ in 0..10 {
            for version in [0, 1, 1, 0] {
                let start = Instant::now();
                if version == 0 {
                    sweep(&mut actual, &mut reference);
                } else {
                    sweep(&mut actual, &mut contains);
                }
                samples[version].push(start.elapsed().as_nanos());
                assert_eq!(actual, expected);
            }
        }
        println!(
            "{name} rows={ROWS} hits={} lowercase_strings={old_strings}/{new_strings} reference_ns={:?} candidate_ns={:?}",
            expected.len(),
            samples[0],
            samples[1]
        );
    }
}
