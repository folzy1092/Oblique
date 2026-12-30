// SPDX-License-Identifier: GPL-3.0-or-later
//! Literal metadata only. Never evaluate Python, resolve an import, interpret
//! a dependency or follow Elyx references. All strings here are untrusted.
use crate::{Error, Format, Metadata, Permission};
use oblique_migration::plugin::{MAX_MANIFEST_BYTES, MAX_SOURCE_BYTES};
use serde::{Deserialize, Deserializer, de::Error as _};
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::BTreeSet, str::Lines};

const MAX_LIST: usize = 64;

/// JSON escapes need an owned copy. Every check applies to the decoded text,
/// including the control characters of a field that is otherwise ignored.
#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow, deserialize_with = "decoded")] Cow<'a, str>);

fn decoded<'de: 'a, 'a, D: Deserializer<'de>>(source: D) -> Result<Cow<'a, str>, D::Error> {
    #[derive(Deserialize)]
    struct Raw<'a>(#[serde(borrow)] Cow<'a, str>);
    let Raw(text) = Raw::deserialize(source)?;
    if has_control(&text) {
        return Err(D::Error::custom("control character"));
    }
    Ok(text)
}

fn has_control(text: &str) -> bool {
    text.bytes()
        .any(|b| b.is_ascii_control() && !matches!(b, b'\r' | b'\n' | b'\t'))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Strings<'a> {
    #[serde(borrow)]
    One(Text<'a>),
    Many(Vec<Text<'a>>),
}

impl Strings<'_> {
    fn items(&self) -> Result<Vec<&str>, Error> {
        let items: Vec<_> = match self {
            Self::One(Text(text)) if text.is_empty() => vec![],
            Self::One(Text(text)) => text.split(',').take(MAX_LIST + 1).map(str::trim).collect(),
            Self::Many(items) => items.iter().map(|item| item.0.as_ref()).collect(),
        };
        if items.len() > MAX_LIST || items.iter().any(|s| s.is_empty() || s.len() > 256) {
            return Err(Error::Limit);
        }
        Ok(items)
    }

    fn permissions(&self) -> Result<Vec<Permission>, Error> {
        let mut result = vec![];
        for key in self.items()? {
            let permission = match key {
                "ui" => Permission::Ui,
                "messages.read" => Permission::MessagesRead,
                "messages.send" => Permission::MessagesSend,
                "network" => Permission::Network,
                "files" => Permission::Files,
                "intents" => Permission::Intents,
                "settings" => Permission::Settings,
                "hooks" => Permission::Hooks,
                "native" => Permission::Native,
                _ => Permission::Unknown,
            };
            if !result.contains(&permission) {
                result.push(permission);
            }
        }
        Ok(result)
    }
}

/// An explicitly selected standalone Elyx metainfo.json, never an arbitrary
/// JSON object. Unknown fields and duplicate decoded keys or aliases fail.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields<'a> {
    #[serde(alias = "__id__", borrow)]
    id: Option<Text<'a>>,
    #[serde(alias = "__name__", borrow)]
    name: Option<Text<'a>>,
    #[serde(alias = "__version__", borrow)]
    version: Option<Text<'a>>,
    #[serde(alias = "__sdk_version__", borrow)]
    sdk_version: Option<Text<'a>>,
    #[serde(alias = "__requirements__", borrow)]
    requirements: Option<Strings<'a>>,
    #[serde(alias = "__permissions__", borrow)]
    permissions: Option<Strings<'a>>,
    #[serde(rename = "description", alias = "__description__", borrow)]
    _description: Option<Text<'a>>,
    #[serde(rename = "author", alias = "__author__", borrow)]
    _author: Option<Text<'a>>,
    #[serde(rename = "app_version", alias = "__app_version__", borrow)]
    _app_version: Option<Text<'a>>,
    #[serde(rename = "min_version", alias = "__min_version__", borrow)]
    _min_version: Option<Text<'a>>,
    #[serde(rename = "icon", alias = "__icon__", borrow)]
    _icon: Option<Text<'a>>,
    #[serde(rename = "desktop", alias = "__desktop__")]
    _desktop: Option<bool>,
}

fn literal(input: &str) -> Result<(&str, &str), Error> {
    let quote = input
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"'))
        .ok_or(Error::Manifest)?;
    let (text, remainder) = input[1..].split_once(quote).ok_or(Error::Manifest)?;
    if text.contains('\\') || text.chars().any(char::is_control) {
        return Err(Error::Manifest);
    }
    Ok((text, remainder.trim_start()))
}

fn end(input: &str) -> Result<(), Error> {
    if input.is_empty() || input.starts_with('#') {
        Ok(())
    } else {
        Err(Error::Manifest)
    }
}

fn single(input: &str) -> Result<Text<'_>, Error> {
    let (value, tail) = literal(input)?;
    end(tail)?;
    Ok(Text(Cow::Borrowed(value)))
}

fn strings<'a>(input: &'a str, lines: &mut Lines<'a>) -> Result<Strings<'a>, Error> {
    let close = match input.as_bytes().first() {
        Some(b'[') => ']',
        Some(b'(') => ')',
        Some(b'{') => '}',
        _ => return single(input).map(Strings::One),
    };
    let mut rest = &input[1..];
    let mut items = Vec::new();
    let mut needs_comma = false;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() || rest.starts_with('#') {
            rest = lines.next().ok_or(Error::Manifest)?;
        } else if let Some(tail) = rest.strip_prefix(close) {
            end(tail.trim_start())?;
            return Ok(Strings::Many(items));
        } else if needs_comma {
            rest = rest.strip_prefix(',').ok_or(Error::Manifest)?;
            needs_comma = false;
        } else {
            if items.len() == MAX_LIST {
                return Err(Error::Limit);
            }
            let (item, tail) = literal(rest)?;
            items.push(Text(Cow::Borrowed(item)));
            rest = tail;
            needs_comma = true;
        }
    }
}

fn declarations(text: &str) -> Result<Fields<'_>, Error> {
    let mut fields = Fields::default();
    let mut lines = text.lines();
    let mut seen = BTreeSet::new();
    let mut body = false;
    while let Some(line) = lines.next() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if !body
            && (line.starts_with("from ") || line.starts_with("import "))
            && line
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " \t.,_*".contains(c))
        {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            body = true;
            continue;
        };
        let key = key.trim_end();
        if !key.starts_with("__") || !key.ends_with("__") {
            body = true;
            continue;
        }
        if body || seen.len() == 32 || !seen.insert(key) {
            return Err(Error::Manifest);
        }
        let value = value.trim_start();
        match key {
            "__id__" => fields.id = Some(single(value)?),
            "__name__" => fields.name = Some(single(value)?),
            "__version__" => fields.version = Some(single(value)?),
            "__sdk_version__" => fields.sdk_version = Some(single(value)?),
            "__requirements__" => fields.requirements = Some(strings(value, &mut lines)?),
            "__permissions__" => fields.permissions = Some(strings(value, &mut lines)?),
            "__author__" | "__description__" | "__app_version__" | "__min_version__"
            | "__icon__" | "__ported_from__" | "__desktop_os__" | "__category__" => {
                single(value)?;
            }
            "__beta__" | "__desktop__" => {
                let tail = value
                    .strip_prefix("True")
                    .or_else(|| value.strip_prefix("False"))
                    .ok_or(Error::Manifest)?;
                end(tail.trim_start())?;
            }
            _ => return Err(Error::Manifest),
        }
    }
    Ok(fields)
}

fn version(value: &str) -> Result<String, Error> {
    if !(1..=32).contains(&value.len())
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+-_<>~=!".contains(&b))
    {
        return Err(Error::Manifest);
    }
    Ok(value.to_owned())
}

pub(crate) fn parse(format: Format, bytes: &[u8], generation: [u8; 16]) -> Result<Metadata, Error> {
    let elyx = format == Format::ElyxMetadata;
    let limit = if elyx {
        MAX_MANIFEST_BYTES
    } else {
        MAX_SOURCE_BYTES
    };
    if bytes.len() > limit {
        return Err(Error::Limit);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Manifest)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if has_control(text) {
        return Err(Error::Manifest);
    }
    let fields = if elyx {
        // serde accepts positional tuples for structs as well. Only an
        // explicit JSON mapping is a valid Elyx metadata declaration.
        if !text.trim_start().starts_with('{') {
            return Err(Error::Manifest);
        }
        serde_json::from_str::<Fields<'_>>(text).map_err(|_| Error::Manifest)?
    } else {
        declarations(text)?
    };
    let id = fields.id.as_ref().ok_or(Error::Manifest)?.0.as_ref();
    if !(2..=32).contains(&id.len())
        || !id.as_bytes()[0].is_ascii_alphabetic()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(Error::Manifest);
    }
    let name = fields.name.as_ref().map_or(id, |name| &name.0);
    // Trimming must not hide an escaped line break or tab. Raw ones never get
    // here, so this cannot reject a name that is already in quarantine.
    if name.bytes().any(|b| b.is_ascii_control()) {
        return Err(Error::Manifest);
    }
    let name = name.trim();
    if !(1..=80).contains(&name.chars().count())
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._+-()[]'&".contains(c))
    {
        return Err(Error::Manifest);
    }
    let default_version = if elyx { "1.0.0" } else { "1.0" };
    Ok(Metadata {
        id: id.to_owned(),
        name: name.to_owned(),
        version: version(fields.version.as_ref().map_or(default_version, |v| &v.0))?,
        sdk_version: fields.sdk_version.map(|v| version(&v.0)).transpose()?,
        requests_dependencies: fields
            .requirements
            .as_ref()
            .map(Strings::items)
            .transpose()?
            .is_some_and(|v| !v.is_empty()),
        permissions: fields
            .permissions
            .as_ref()
            .map(Strings::permissions)
            .transpose()?,
        format,
        bytes: bytes.len(),
        digest: Sha256::digest(bytes).into(),
        generation,
    })
}
