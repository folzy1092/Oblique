// SPDX-License-Identifier: GPL-3.0-or-later
//! Local classification adapted from MawGram 0.7.0, extera/exd_safety.cpp,
//! LooksLikeSecret. Copyright 2014–2026 The Telegram Desktop Authors and
//! MawGram contributors. Match fixed patterns only. No clipboard access.
use regex::Regex;
use std::sync::LazyLock;

// MawGram's provider signatures use ASCII boundaries, even in a Unicode
// document. Replace the bot-id negative lookbehind with a left delimiter.
static SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?x)
        (?:^|[^0-9])[0-9]{6,12}:(?:AA[A-Za-z0-9_-]{30,}|[A-Za-z0-9_-]{33,})
      | hooks\.slack\.com/services/[A-Za-z0-9/]{20,}
      | discord(?:app)?\.com/api/webhooks/[0-9]+/[A-Za-z0-9_-]{20,}
      | -----BEGIN\x20[A-Z\x20]*PRIVATE\x20KEY(?:\x20BLOCK)?-----
      | (?-u:\b)(?:
            sk-(?:(?:ant|proj|or|svcacct|admin|live|test|or-v1)-[A-Za-z0-9_-]{4,}|[A-Za-z0-9_-]{16,})
          | (?:sk|pk|rk)_(?:live|test)_[A-Za-z0-9]{10,}
          | (?:whsec_|gsk_|fw_)[A-Za-z0-9]{16,}
          | (?:AIza|ya29\.|nvapi-|pypi-|hrku-|vercel_|figd_|y0_|AQVN)[A-Za-z0-9_-]{20,}
          | (?:AQ\.|GOCSPX-|dckr_pat_|sb_secret_)[A-Za-z0-9_-]{16,}
          | (?:gh[pousr]_|ATBB|hf_|r8_|xai-|pplx-|npm_|nfp_|lin_api_)[A-Za-z0-9]{20,}
          | github_pat_[A-Za-z0-9_]{20,}
          | gl(?:pat|dt|rt|ptt|cbt|soat|ft|imt|agent)-[A-Za-z0-9_-]{16,}
          | (?:ATATT3|sntry[su]_|gl(?:sa|c)_)[A-Za-z0-9_=-]{20,}
          | do[por]_v1_[a-f0-9]{32,}
          | sbp_[a-f0-9]{20,}
          | (?:secret|ntn)_[A-Za-z0-9]{30,}
          | shp(?:at|ca|pa|ss)_[a-fA-F0-9]{20,}
          | (?:xox[abposre]-|xapp-[0-9]-)[A-Za-z0-9-]{10,}
          | [MNO][A-Za-z0-9_-]{23,27}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}
          | SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}
          | (?:SK|AC|key-)[a-f0-9]{32}(?-u:\b)
          | [a-f0-9]{32}-us[0-9]{1,2}(?-u:\b)
          | (?:AKIA|ASIA|AGPA|AIDA|AROA)[0-9A-Z]{16}(?-u:\b)
          | PMAK-[a-f0-9]{24}-[a-f0-9]{34}(?-u:\b)
          | NRAK-[A-Z0-9]{20,}
          | t1\.[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{20,}
          | eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}
          | (?:0x)?[a-fA-F0-9]{64}(?-u:\b)
          | (?i:postgres(?:ql)?|mysql|mariadb|mongodb(?:\+srv)?|rediss?|amqps?|mssql|sqlserver|ftp|sftp|ssh|smtp)
            ://[^\s:/@]+:[^\s@/]+@
          | [A-Za-z0-9_.+-]+@[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+:[^\s:]{4,}
        )").expect("static MawGram token patterns")
});

// Keyword rules, unlike provider prefixes, are case-insensitive and Unicode.
const KEYWORD: &str = concat!(
    r"(?:api[_ -]?(?:key|secret)|secret[_ -]?key|client[_ -]?secret|access[_ -]?(?:key|token)|",
    r"(?:auth|bot|refresh)[_ -]?token|bearer|private[_ -]?key|token|secret|password|passwd|",
    r"passcode|pass|pwd|pin|cvv|cvc|seed|mnemonic|пароль|пароли|пасс|пасворд|пин|пин-код|",
    r"пинкод|токен|ключ|секрет|код доступа|сид-фраза|сид)"
);

static BEARER_OR_SEED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{16,}|",
        r"(?:seed|mnemonic|сид[- ]?фраза|сид|recovery phrase|фраза восстановления)\s*[:=-]?\s*",
        r"(?:[a-z]{3,8}\s+){2,}[a-z]{3,8}"
    ))
    .expect("static bearer and recovery phrase patterns")
});
static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &[
            "(?i)",
            KEYWORD,
            r#"[^\n:=]{0,40}?(?:\s*[:=]|\s+-)\s*["']?(\S{3,})"#,
        ]
        .concat(),
    )
    .expect("static secret assignment pattern")
});
static SPACED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &[
            r"(?i)\b",
            KEYWORD,
            r#"\s+(?:от\s+\S+\s+|for\s+\S+\s+|is\s+|это\s+)?["']?(\S{4,})"#,
        ]
        .concat(),
    )
    .expect("static secret word pattern")
});
static URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://|www\.)\S+|\b[\w-]+(?:\.[\w-]+)*\.[a-z]{2,}/\S*")
        .expect("static URL exclusion pattern")
});
static DECIMAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d").expect("decimal digit"));

fn digit(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_digit()
    } else {
        c.is_numeric() && DECIMAL.is_match(c.encode_utf8(&mut [0; 4]))
    }
}

fn strong_value(value: &str, assigned: bool) -> bool {
    let value = value.trim_end_matches(['"', '\'', '.', ',', ';', ')']);
    if value.encode_utf16().take(4).count() < 4 {
        return false;
    }
    let mut classes = 0u8;
    let mut digits_only = true;
    for c in value.chars() {
        let decimal = digit(c);
        digits_only &= decimal;
        classes |= if c.is_uppercase() {
            1
        } else if c.is_lowercase() {
            2
        } else if decimal {
            4
        } else if !c.is_alphanumeric() {
            8
        } else {
            0
        };
    }
    (assigned && digits_only) || classes.count_ones() >= 2
}

fn random_word(word: &str) -> bool {
    if word.len() < 20 {
        return false;
    }
    let upper = word.bytes().any(|b| b.is_ascii_uppercase());
    let lower = word.bytes().any(|b| b.is_ascii_lowercase());
    let digits = word.bytes().filter(u8::is_ascii_digit).count();
    (upper && lower && digits >= 2)
        || ((upper || lower)
            && digits >= 6
            && word.len() >= 24
            && !word.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn lone_password(text: &str) -> bool {
    let t = text.trim();
    if !(8..=64).contains(&t.encode_utf16().take(65).count())
        || t.chars().any(char::is_whitespace)
        || t.starts_with(['@', '#', '/', '+'])
        || t.contains("://")
        || URL.is_match(t)
    {
        return false;
    }
    let mut lower = false;
    let mut decimal = false;
    let mut upper_or_symbol = false;
    for c in t.chars() {
        if c.is_alphabetic() {
            lower |= c.is_lowercase();
            upper_or_symbol |= c.is_uppercase();
        } else if digit(c) {
            decimal = true;
        } else {
            upper_or_symbol = true;
        }
    }
    lower && decimal && upper_or_symbol
}

pub(crate) fn looks_like_secret(text: &str) -> bool {
    // No caller can cause an unbounded regex scan. The editor accepts at
    // most 4096 Unicode scalar values, each at most four UTF-8 bytes.
    if text.len() > 16_384 {
        return true;
    }
    if text.trim().encode_utf16().take(6).count() < 6 {
        return false;
    }
    SIGNATURE.is_match(text)
        || BEARER_OR_SEED.is_match(text)
        || ASSIGNED
            .captures_iter(text)
            .any(|m| strong_value(&m[1], true))
        || SPACED
            .captures_iter(text)
            .any(|m| strong_value(&m[1], false))
        || URL.split(text).any(|part| {
            part.split(|c: char| !(c.is_ascii_alphanumeric() || "_+/=-".contains(c)))
                .any(random_word)
        })
        || lone_password(text)
}
