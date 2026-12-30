// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_store::{Record, Store};
use std::fs;
use tempfile::TempDir;

const SOURCE: &str = r#"# A synthetic SDK declaration
from base_plugin import BasePlugin
__id__ = "desktop_demo"
__name__ = "Образец"
__version__ = '1.2'
__sdk_version__ = '1.4.6.2'
__desktop__ = True
__permissions__ = [
    "ui", "settings",
    'messages.read', # untrusted declaration
    'ui', 'native', 'future',
]
__requirements__ = ('sample',)
# The remaining content is inert.
class Demo(BasePlugin):
    pass
"#;
const ELYX: &str = r#"{"id":"sample_elyx","name":"Second","desktop":true,"requirements":[]}"#;
const PASS: &[u8] = b"locally generated test data";

fn sandbox() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let root = temp.path().to_owned();
    #[cfg(not(windows))]
    let root = temp.path().canonicalize().unwrap();
    (temp, root)
}

fn parsed(source: &str) -> Result<Metadata, Error> {
    manifest::parse(Format::Plugin, source.as_bytes(), [1; 16])
}

#[test]
fn sdk_declarations_are_claims_only() {
    let meta = parsed(SOURCE).unwrap();
    assert_eq!(meta.id, "desktop_demo");
    assert_eq!(meta.name, "Образец");
    assert_eq!(meta.version, "1.2");
    assert_eq!(meta.sdk_version.as_deref(), Some("1.4.6.2"));
    assert_eq!(meta.bytes, SOURCE.len());
    assert!(meta.requests_dependencies);
    assert_eq!(
        meta.permissions,
        Some(vec![
            Permission::Ui,
            Permission::Settings,
            Permission::MessagesRead,
            Permission::Native,
            Permission::Unknown
        ])
    );
    let omitted = parsed("__id__='demo'").unwrap();
    assert_eq!(omitted.permissions, None);
    assert_eq!(omitted.name, "demo");
    assert_eq!(omitted.version, "1.0");
    let empty = parsed("__id__='demo'\n__permissions__=[]").unwrap();
    assert_eq!(empty.permissions, Some(vec![]));
    let declared =
        parsed("__id__='demo'\n__permissions__='network, files, messages.send, intents, hooks'")
            .unwrap();
    let names: Vec<_> = declared
        .permissions
        .unwrap()
        .into_iter()
        .map(Permission::as_str)
        .collect();
    assert_eq!(
        names,
        ["network", "files", "messages.send", "intents", "hooks"]
    );
}

#[test]
fn unsupported_and_ambiguous_declarations_fail_closed() {
    for bad in [
        "",
        "__id__='x'",
        "__id__='bad.id'",
        "__id__=sample",
        "__id__='demo' + 'x'",
        "__id__='demo'\n__id__='demo'",
        "  __id__='demo'",
        "__id__='demo'\n__name__='a\u{202e}b'",
        "__id__='demo'\n__permissions__=['ui'",
        "__id__='demo'\n__version__='0'\0",
        "__id__='demo'\n__requirements__=[item]",
        "__id__='demo'\n__name__='abc' 'def'",
        "__id__='demo'\n__desktop__=TrueValue",
        "class Example:\n    __id__='demo'",
        "__id__='demo'\n__unknown__='test'",
        "__id__='demo'\n__permissions__=['ui' 'files']",
    ] {
        assert_eq!(parsed(bad), Err(Error::Manifest));
    }
    assert_eq!(
        manifest::parse(Format::Plugin, &[255], [0; 16]),
        Err(Error::Manifest)
    );
    let too_many = format!("__id__='demo'\n__permissions__=[{}]", "'ui',".repeat(65));
    assert_eq!(parsed(&too_many), Err(Error::Limit));
}

#[test]
fn explicit_elyx_json_only() {
    let parse = |json: &str| manifest::parse(Format::ElyxMetadata, json.as_bytes(), [1; 16]);
    let meta = parse(ELYX).unwrap();
    assert_eq!(meta.id, "sample_elyx");
    assert_eq!(meta.version, "1.0.0");
    assert!(!meta.requests_dependencies);
    let aliases =
        parse(r#"{"__id__":"demo","__permissions__":["ui"],"requirements":"sample"}"#).unwrap();
    assert!(aliases.requests_dependencies);
    assert_eq!(aliases.permissions, Some(vec![Permission::Ui]));
    for invalid in [
        r#"{"id":"demo","__id__":"test"}"#,
        r#"{"id":"demo","i\u0064":"test"}"#,
        r#"{"id":"demo","settings":{}}"#,
        r#"{"id":"demo","main":"main.py"}"#,
        r#"{"id":"demo","version":1}"#,
        r#"{"id":"demo","permissions":{}}"#,
        r#"{"id":"demo"}{}"#,
        r#"["demo"]"#,
        "{}",
        "[",
    ] {
        assert_eq!(parse(invalid), Err(Error::Manifest));
    }
    assert_eq!(
        parse(&" ".repeat(plugin::MAX_MANIFEST_BYTES + 1)),
        Err(Error::Limit)
    );
}

#[test]
fn json_escapes_are_decoded_before_every_check() {
    let parse = |json: &str| manifest::parse(Format::ElyxMetadata, json.as_bytes(), [1; 16]);
    // Python's json.dump writes other alphabets this way by default.
    let m = parse(
        r#"{"\u0069d":"de\u006do","name":"\u041f\u0440\u0438\u043c\u0435\u0440",
            "version":"1\u002e2","description":"First line\nSecond \"line\"",
            "requirements":["a\u002db"],"permissions":["\u0075i","net\u0077ork"]}"#,
    )
    .unwrap();
    assert_eq!((m.id.as_str(), m.name.as_str()), ("demo", "Пример"));
    assert_eq!(m.version, "1.2");
    assert!(m.requests_dependencies);
    assert_eq!(
        m.permissions,
        Some(vec![Permission::Ui, Permission::Network])
    );
    let list = parse(r#"{"id":"demo","permissions":"ui\u002cfiles"}"#).unwrap();
    assert_eq!(
        list.permissions,
        Some(vec![Permission::Ui, Permission::Files])
    );
    for unsafe_text in [
        r#"{"id":"demo","name":"a\u202eb"}"#,
        r#"{"id":"demo","name":"a\u0000b"}"#,
        r#"{"id":"demo","name":"a\nb"}"#,
        r#"{"id":"demo","name":"demo\n"}"#,
        r#"{"id":"demo","description":"a\u0000b"}"#,
        r#"{"id":"demo","author":"a\u007fb"}"#,
        r#"{"id":"demo","requirements":["a\u001bb"]}"#,
        r#"{"id":"demo","permissions":"ui,\u0000"}"#,
        r#"{"id":"demo","name":"\u200b"}"#,
        r#"{"id":"demo","name":"\ud800"}"#,
        r#"{"id":"d\u002e\u002e\u002fo"}"#,
        r#"{"id":"\u0434emo"}"#,
        r#"{"id":"demo","version":"1\u0020"}"#,
        r#"{"id":"demo","\u0069d":"other"}"#,
        r#"{"id":"demo","__\u0069d__":"other"}"#,
        r#"{"id":"demo","requirements":["\u0020",""]}"#,
    ] {
        assert!(parse(unsafe_text).is_err(), "{unsafe_text}");
    }
    let long = format!(r#"{{"id":"demo","name":"{}"}}"#, r"\u0430".repeat(81));
    assert!(parse(&long).is_err());
}

#[test]
fn only_one_selected_legacy_child_or_standalone_file() {
    let (_dir, root) = sandbox();
    let folder = root.join("tdata/plugins");
    fs::create_dir_all(&folder).unwrap();
    let selected = folder.join("desktop_demo.plugin");
    fs::write(&selected, SOURCE).unwrap();
    let plan = preview(&selected).unwrap();
    let debug = format!("{plan:?} {:?}", plan.metadata());
    for private in [
        "desktop_demo",
        "Образец",
        "sample",
        "tdata",
        "id:",
        "digest",
        "generation",
    ] {
        assert!(!debug.contains(private));
    }
    for rejected in [
        "tdata/plugins/_trusted.json",
        "tdata/plugins/_state.json",
        "tdata/plugins/settings.json",
        "tdata/plugins/metainfo.json",
        "tdata/other/sample.py",
        "tdata/plugins/settings/sample.py",
        "tdata/plugin_deps/sample.py",
        "tdata/ai_ports/sample.plugin",
        "tdata/plugins/nested/sample.plugin",
        "settings/sample.py",
        "plugin_deps/sample.py",
        "ai_ports/sample.py",
        "tdata/plugins/../demo.py",
        "demo.elyx",
        "demo.eaf",
        "demo.elyx.zip",
        "demo.eaf.zip",
        "demo.zip",
        "demo.json",
        "CON.py",
        "bad:sample.py",
    ] {
        assert!(matches!(
            preview(&root.join(rejected)),
            Err(Error::UnsafePath | Error::Unsupported)
        ));
    }
    assert_eq!(
        preview(Path::new("relative.py")).unwrap_err(),
        Error::UnsafePath
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    let script = root.join("fixture.PY");
    fs::write(&script, SOURCE).unwrap();
    assert_eq!(preview(&script).unwrap().metadata().format, Format::Python);
    fs::write(&script, vec![b' '; plugin::MAX_SOURCE_BYTES + 1]).unwrap();
    assert_eq!(preview(&script).unwrap_err(), Error::Limit);
}

#[test]
fn links_and_directories_never_supply_a_source() {
    let (_dir, root) = sandbox();
    let script = root.join("fixture.plugin");
    fs::write(&script, SOURCE).unwrap();
    let alias = root.join("alias.plugin");
    fs::hard_link(&script, &alias).unwrap();
    assert_eq!(preview(&alias).unwrap_err(), Error::UnsafePath);
    let folder = root.join("folder.plugin");
    fs::create_dir(&folder).unwrap();
    assert_eq!(preview(&folder).unwrap_err(), Error::UnsafePath);
    #[cfg(unix)]
    {
        let link = root.join("link.py");
        std::os::unix::fs::symlink(&script, &link).unwrap();
        assert_eq!(preview(&link).unwrap_err(), Error::UnsafePath);
        let dirlink = root.join("dirlink");
        std::os::unix::fs::symlink(&folder, &dirlink).unwrap();
        assert_eq!(
            preview(&dirlink.join("demo.py")).unwrap_err(),
            Error::UnsafePath
        );
    }
}

#[test]
fn explicit_consent_and_exact_snapshot_are_both_required() {
    let (_dir, root) = sandbox();
    let script = root.join("demo.plugin");
    fs::write(&script, SOURCE).unwrap();
    let store = Store::create(&root.join("private"), PASS, b"test preferences").unwrap();
    let target = store.plugin_quarantine();
    assert_eq!(
        preview(&script)
            .unwrap()
            .quarantine(target, Consent::default()),
        Err(Error::Declined)
    );
    let old = preview(&script).unwrap();
    fs::write(&script, SOURCE.replace("inert", "other")).unwrap();
    assert_eq!(
        old.quarantine(target, Consent::KeepDisabled),
        Err(Error::Changed)
    );
    let old = preview(&script).unwrap();
    let original = root.join("original.plugin");
    fs::rename(&script, &original).unwrap();
    fs::copy(&original, &script).unwrap();
    assert_eq!(
        old.quarantine(target, Consent::KeepDisabled),
        Err(Error::Changed)
    );
    assert!(target.read().unwrap().is_none());
}

#[test]
fn encrypted_disabled_copies_survive_reopen_and_remove_individually() {
    let (_dir, root) = sandbox();
    let script = root.join("demo.plugin");
    let manifest = root.join("metainfo.json");
    fs::write(&script, SOURCE).unwrap();
    fs::write(&manifest, ELYX).unwrap();
    let private = root.join("private");
    {
        let store = Store::create(&private, PASS, b"test preferences").unwrap();
        let target = store.plugin_quarantine();
        assert!(list(target).unwrap().is_empty());
        preview(&script)
            .unwrap()
            .quarantine(target, Consent::KeepDisabled)
            .unwrap();
        preview(&manifest)
            .unwrap()
            .quarantine(target, Consent::KeepDisabled)
            .unwrap();
        let duplicate = root.join("case.py");
        fs::write(&duplicate, SOURCE.replace("desktop_demo", "Desktop_Demo")).unwrap();
        assert_eq!(
            preview(&duplicate)
                .unwrap()
                .quarantine(target, Consent::KeepDisabled),
            Err(Error::Duplicate)
        );
        assert_eq!(
            store.read(Record::Preferences).unwrap().unwrap().as_slice(),
            b"test preferences"
        );
        assert!(store.read(Record::Owner(1)).unwrap().is_none());
        assert!(store.read(Record::Session(1)).unwrap().is_none());
    }
    assert_eq!(fs::read_dir(&private).unwrap().count(), 1);
    let disk = fs::read(private.join("profile.redb")).unwrap();
    for marker in [
        b"desktop_demo".as_slice(),
        b"sample_elyx",
        b"class Demo(BasePlugin)",
    ] {
        assert!(!disk.windows(marker.len()).any(|bytes| bytes == marker));
    }
    let store = Store::open(&private, PASS, false).unwrap();
    let target = store.plugin_quarantine();
    let items = list(target).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].id, "desktop_demo");
    assert_eq!(items[1].id, "sample_elyx");
    remove(target, &items[0]).unwrap();
    assert_eq!(list(target).unwrap(), items[1..]);
    preview(&script)
        .unwrap()
        .quarantine(target, Consent::KeepDisabled)
        .unwrap();
    assert_eq!(remove(target, &items[0]), Err(Error::Stale));
    let latest = list(target).unwrap();
    remove(target, &latest[1]).unwrap();
    remove(target, &latest[0]).unwrap();
    assert!(target.read().unwrap().is_none());
    assert_eq!(fs::read_to_string(script).unwrap(), SOURCE);
    assert_eq!(fs::read_to_string(manifest).unwrap(), ELYX);
}

#[test]
fn damaged_record_is_never_scanned_at_startup_or_overwritten() {
    let (_dir, root) = sandbox();
    let private = root.join("private");
    let store = Store::create(&private, PASS, b"test preferences").unwrap();
    let target = store.plugin_quarantine();
    target
        .update::<Error>(|_| {
            assert_eq!(target.update::<Error>(|_| Ok(None)), Err(Error::Storage));
            Ok(Some(zeroize::Zeroizing::new(vec![0, 1, 2])))
        })
        .unwrap();
    drop(store);
    let store = Store::open(&private, PASS, false).unwrap();
    let target = store.plugin_quarantine();
    assert_eq!(list(target), Err(Error::Corrupt));
    let script = root.join("demo.plugin");
    fs::write(&script, SOURCE).unwrap();
    assert_eq!(
        preview(&script)
            .unwrap()
            .quarantine(target, Consent::KeepDisabled),
        Err(Error::Corrupt)
    );
    assert_eq!(target.read().unwrap().unwrap().as_slice(), [0, 1, 2]);
}
