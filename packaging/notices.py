"""Inventory of the release Cargo invocation, including proc macros and build scripts."""
from pathlib import Path, PurePosixPath
import json
import re
import shutil
import tarfile
import tomllib

from common import ROOT, digest, require, write_json
from identity import REPOSITORY

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
NOTICE = re.compile(r"(?:licen[cs]e|unlicense|notice|copyright|copying)(?:$|[-_.].*)", re.I)
# These four files implement or test NSCopying. None contains a license notice.
COPYING_MODULES = {
    f"objc2-foundation-{version}/src/{module}"
    for version in ("0.2.2", "0.3.2")
    for module in ("copying.rs", "tests/copying.rs")
}


LICENSES = Path(__file__).resolve().parent / "licenses"


def supplements():
    index = tomllib.loads((LICENSES / "index.toml").read_text(encoding="utf-8"))
    grouped = {}
    for name, expected in index["hashes"].items():
        require(Path(name).name == name and digest(LICENSES / name) == expected,
                f"License supplement changed: {name}")
    for entry in index["source"]:
        require(entry["texts"].keys() <= index["hashes"].keys(), "Unknown license supplement")
        if "SPDX-MIT-template.txt" in entry["texts"]:
            require(entry.get("review"), "Reference templates require notice review")
        for key in entry["crates"]:
            require(key not in grouped, "Duplicate supplemental license mapping")
            grouped[key] = entry
    return grouped


SUPPLEMENTS = supplements()


def license_files(crate, revision=None):
    """Read only distribution notices from a checksum-verified registry archive."""
    verified = revision is None
    with tarfile.open(crate, "r|gz") as members:
        for member in members:
            path = PurePosixPath(member.name)
            if (revision and member.isfile() and len(path.parts) == 2
                    and path.name == ".cargo_vcs_info.json"):
                require(member.size < 65536, "Oversized Cargo provenance")
                source = json.loads(members.extractfile(member).read())["git"]
                verified = source["sha1"] == revision and not source.get("dirty", False)
                continue
            if member.name in COPYING_MODULES:
                continue
            if not member.isfile() or not (NOTICE.fullmatch(path.name)
                    or (path.parent.name == "fonts" and path.suffix == ".txt")):
                continue
            require(member.size <= 1024 * 1024, "Oversized crate notice")
            text = members.extractfile(member).read()
            require(b"\0" not in text, "Non-text crate notice")
            yield member.name, text
    require(verified, "Crate revision does not match the supplemental license source")


def component(package, build, checksums, notices):
    name, version = package["name"], package["version"]
    expression = re.sub(r"\s*/\s*", " OR ", package["license"] or "")
    require(expression, f"No SPDX license for {name} {version}")
    data = {
        "bom-ref": f"pkg:cargo/{name}@{version}",
        "type": "library",
        "name": name,
        "version": version,
        "licenses": [{"expression": expression}],
    }
    manifest = Path(package["manifest_path"]).resolve()
    if package["source"] is None:
        require(manifest.is_relative_to(ROOT), "Unexpected external path dependency")
        data["externalReferences"] = [{"type": "vcs", "url": f"{REPOSITORY}/tree/{build.commit}"}]
        return data

    require(package["source"] == REGISTRY, "Unexpected package registry")
    source = f"https://crates.io/api/v1/crates/{name}/{version}/download"
    cache = manifest.parents[3] / "cache" / manifest.parents[1].name
    archive = cache / f"{name}-{version}.crate"
    checksum = checksums[(name, version)]
    require(digest(archive) == checksum, f"Invalid registry archive for {name} {version}")
    data["purl"] = data["bom-ref"]
    data["externalReferences"] = [{"type": "distribution", "url": source,
                                   "hashes": [{"alg": "SHA-256", "content": checksum}]}]
    notices.write(f"\n=== {name} {version} | {expression} ===\n{source}\nSHA-256 {checksum}\n".encode())
    files = []
    extra = SUPPLEMENTS.get(f"{name}@{version}", {})
    for path, text in license_files(archive, extra.get("commit")):
        files.append(path)
        notices.write(f"\n--- {path} ---\n".encode() + text + b"\n")
    for filename, url in extra.get("texts", {}).items():
        files.append(filename)
        notices.write(f"\n--- {url} ---\n".encode() + (LICENSES / filename).read_bytes() + b"\n")
    review = extra.get("review") if files else "No bundled license text. Review before publication."
    if review:
        notices.write((review + "\n").encode())
        data["properties"] = [{"name": "oblique:notice-review", "value": review}]
    return data


def generate(destination, build, metadata, compiled):
    destination.mkdir()
    for name in ("README.md", "LICENSE", "LEGAL", "AUTHORS.md", "THIRD_PARTY_NOTICES.md",
                 "docs/LICENSE.MawGram"):
        shutil.copyfile(ROOT / name, destination / Path(name).name)

    lock = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))
    checksums = {(p["name"], p["version"]): p["checksum"]
                 for p in lock["package"] if p.get("source") == REGISTRY}
    packages = {p["id"]: p for p in metadata["packages"]}
    components = {}
    with (destination / "DEPENDENCY_NOTICES.txt").open("wb") as notices:
        notices.write(b"Crates compiled for Oblique. Unmodified registry sources.\n"
                      b"Includes build dependencies. See THIRD_PARTY_NOTICES.md for attribution.\n")
        for key in sorted(compiled):
            components[key] = component(packages[key], build, checksums, notices)

    root, = [key for key, item in components.items() if item["name"] == "oblique"]
    app = components[root]
    app["type"] = "application"
    app["properties"] = [{"name": "oblique:target", "value": build.target},
                         {"name": "oblique:source-commit", "value": build.commit}]
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    dependencies = []
    for key, item in components.items():
        edges = {d["pkg"] for d in nodes[key]["deps"] if d["pkg"] in components
                 and any(k["kind"] != "dev" for k in d["dep_kinds"])}
        dependencies.append({"ref": item["bom-ref"],
                             "dependsOn": sorted(components[d]["bom-ref"] for d in edges)})
    del components[root]
    write_json(destination / "SBOM.cdx.json", {
        "bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1,
        "metadata": {"component": app},
        "components": list(components.values()),
        "dependencies": dependencies,
    })
    missing = sum("properties" in p for p in components.values())
    print(f"Inventoried {len(components)} dependencies. {missing} require further notice review.")
