// SPDX-License-Identifier: GPL-3.0-or-later
//! Match a query already lowercased by the dialog model. A query edit may
//! inspect two fields on every loaded row. Keep no copy of those fields.

// Also runnable with rustc --test, without compiling the UI.
#[cfg(test)]
#[path = "dialog_search/tests.rs"]
mod tests;

pub(crate) fn contains(text: &str, query: &str) -> bool {
    scan(text, query).unwrap_or_else(|| text.to_lowercase().contains(query))
}

// Only return a scalar when it is a complete, context-free mapping. Rust's
// string lowercasing handles final sigma and expansions (e.g. İ → i + ◌̇).
fn lower(c: char) -> Option<char> {
    match c {
        c if c.is_ascii() => Some(c.to_ascii_lowercase()),
        'а'..='я' | 'ё' => Some(c),
        'А'..='Я' => char::from_u32(c as u32 + ('а' as u32 - 'А' as u32)),
        'Σ' => None,
        _ => {
            let mut letters = c.to_lowercase();
            let first = letters.next()?;
            letters.next().is_none().then_some(first)
        }
    }
}

// None delegates the *whole* field to str::to_lowercase. A suffix alone
// could lack the context that determines whether Σ becomes σ or ς.
fn scan(text: &str, query: &str) -> Option<bool> {
    // For long ASCII runs the standard library's bulk conversion and search
    // beat scalar scanning. Also avoid rescanning a long prefix if one of
    // the special mappings occurs near the end of a field.
    if text.len() >= 64 && (text.is_ascii() || text.contains('Σ') || text.contains('İ')) {
        return None;
    }
    let mut needle = query.chars();
    let Some(first) = needle.next() else {
        return Some(true);
    };
    let mut chars = text.chars();
    // Overlapping prefixes in repetitive text can cause quadratic rescans.
    // Share one comparison budget across all starts, capped at the input
    // limit. Longer lowercase expansions still use the full standard search.
    let mut budget = text.len().min(128);
    'start: while let Some(c) = chars.next() {
        if lower(c)? != first {
            continue;
        }
        let mut tail = chars.clone();
        for expected in needle.clone() {
            budget = budget.checked_sub(1)?;
            let Some(next) = tail.next() else {
                return Some(false);
            };
            if lower(next)? != expected {
                continue 'start;
            }
        }
        return Some(true);
    }
    Some(false)
}
