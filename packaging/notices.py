"""Inventory of the release Cargo invocation, including proc macros and build scripts."""
from pathlib import Path, PurePosixPath
from hashlib import sha256
import json
import re
import shutil
import tarfile
import tomllib

from common import ROOT, digest, require, write_json
from identity import REPOSITORY

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
LICENSE_FILE = re.compile(r"(?:licen[cs]es?|unlicen[cs]e|copying)(?:$|[-_.].*)", re.I)
ATTRIBUTION = re.compile(
    r"(?:notices?|copyrights?|authors?|contributors?|credits?|attributions?|third[-_]party)(?:$|[-_.].*)",
    re.I,
)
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


def license_text(path):
    return bool(LICENSE_FILE.fullmatch(path.name) or
                (path.parent.name == "fonts" and path.suffix == ".txt"
                 and not ATTRIBUTION.fullmatch(path.name)))


# Preserve embedded notices verbatim without shipping the data tables or
# unrelated README content. Review the ranges again on dependency updates.
ADOBE_HEADER = (1, 34, "cdb6b2a4e60de61211f8759676ea2251ed3a42d0d3d7b4e83eaccf4af1c15472")
KHRONOS_GL = (4, 16, "966c337c1f690de86f2cdefc4685550dd1ccde5275b530c11714d4fa68522b77")
KHRONOS_EGL = (4, 23, "3981f0fd9ec607c7d492842e29b310685a5c1767b30d52f84bc182778fbd4967")
ANGLE = (4, 6, "f7912b91d0e32c3bea8927ef693a7557b54ece15eaf21f2220449da10e7f475f")
WEBGL = (6, 25, "eac51b81804aa36aa7a4bbf6824f03c7cc8ad0ba30148549fc5849c38496c423")
GL_RS = (1, 13, "7eb15307bafc2e83b48490a5a4f1024f860d00c98b173fb5b8fa11e4e6692a31")
EXCERPTS = {
    "khronos_api": {
        "khronos_api-3.1.0/src/lib.rs": GL_RS,
        "khronos_api-3.1.0/build.rs": GL_RS,
        "khronos_api-3.1.0/api_webgl/specs/latest/1.0/webgl.idl": WEBGL,
        "khronos_api-3.1.0/api_webgl/specs/latest/2.0/webgl2.idl": WEBGL,
        "khronos_api-3.1.0/api/xml/gl.xml": KHRONOS_GL,
        "khronos_api-3.1.0/api/xml/glx.xml": KHRONOS_GL,
        "khronos_api-3.1.0/api/xml/wgl.xml": KHRONOS_GL,
        "khronos_api-3.1.0/api_angle/scripts/gl.xml": KHRONOS_GL,
        "khronos_api-3.1.0/api_angle/scripts/wgl.xml": KHRONOS_GL,
        "khronos_api-3.1.0/api_egl/api/egl.xml": KHRONOS_EGL,
        "khronos_api-3.1.0/api_angle/scripts/egl.xml": KHRONOS_EGL,
        "khronos_api-3.1.0/api_angle/scripts/egl_angle_ext.xml": ANGLE,
        "khronos_api-3.1.0/api_angle/scripts/gl_angle_ext.xml": ANGLE,
    },
    "icu_properties": {
        "icu_properties-2.4.0/data/PropertyValueAliases.txt": (
            1, 5, "1378431ab41bb36d742a51e5084a94ad4a92f694091afb6e8f5b603b1bd7fa47"
        ),
        "icu_properties-2.4.0/data/prop_numbers.txt": (
            1, 2, "a402a8f46136eeb77b36b03a6d0872f03b61b9f087dcf7fdc532600a760ee4d9"
        ),
    },
    "read-fonts": {
        "read-fonts-0.46.0/data/glyphlist.txt": ADOBE_HEADER,
        "read-fonts-0.46.0/data/zapfdingbats.txt": ADOBE_HEADER,
    },
    "cpubits": {
        "cpubits-0.1.1/README.md": (
            39, 40, "d23f9c6b4d9d24efb355d4f1e56a4686d964d344b344904e28761d0535162f33"
        ),
    },
}


def license_files(crate, revision=None, excerpts=None, inputs=None):
    """Read only distribution notices from a checksum-verified registry archive."""
    verified = revision is None
    required = dict(excerpts or {})
    pending = dict(inputs or {})
    with tarfile.open(crate, "r|gz") as members:
        for member in members:
            path = PurePosixPath(member.name)
            if (revision and member.isfile() and len(path.parts) == 2
                    and path.name == ".cargo_vcs_info.json"):
                require(member.size < 65536, "Oversized Cargo provenance")
                source = json.loads(members.extractfile(member).read())["git"]
                verified = source["sha1"] == revision and not source.get("dirty", False)
                continue
            if not member.isfile() or member.name in COPYING_MODULES:
                continue
            printable = license_text(path) or ATTRIBUTION.fullmatch(path.name)
            if not (printable or member.name in required or member.name in pending):
                continue
            # Match whole upstream inputs, even when only the header is printed.
            if member.name in pending:
                require(member.size <= 128 * 1024, "Oversized notice input")
                text = members.extractfile(member).read()
                require(sha256(text).hexdigest() == pending.pop(member.name),
                        f"Notice input changed: {member.name}")
            elif member.name in required:
                text = members.extractfile(member).read(65536)
            else:
                require(member.size <= 1024 * 1024, "Oversized crate notice")
                text = members.extractfile(member).read()
            if member.name in required:
                first, last, expected = required.pop(member.name)
                text = b"".join(text.splitlines(keepends=True)[first - 1:last])
                require(sha256(text).hexdigest() == expected, "Embedded license notice changed")
            elif not printable:
                continue
            require(text.strip() and b"\0" not in text, "Empty or non-text crate notice")
            yield member.name, text
    require(not pending, "Missing supplemental notice input")
    require(not required, "Missing embedded notices, review the pinned dependency version")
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
    extra = SUPPLEMENTS.get(f"{name}@{version}", {})
    # AUTHORS and NOTICE files must travel with the package, but they cannot
    # establish that the underlying license text was included.
    has_license = bool(extra.get("texts"))
    for path, text in license_files(archive, extra.get("commit"), EXCERPTS.get(name),
                                    extra.get("inputs")):
        has_license |= license_text(PurePosixPath(path))
        notices.write(f"\n--- {path} ---\n".encode() + text + b"\n")
    for filename, url in extra.get("texts", {}).items():
        notices.write(f"\n--- {url} ---\n".encode() + (LICENSES / filename).read_bytes() + b"\n")
    review = extra.get("review") if has_license else "No bundled license text. Review before publication."
    if name == "khronos_api" and has_license:
        review = ("Check the ANGLE registry inputs used by the binding generator. "
                  "The XML headers refer to a separate BSD license absent from this crate.")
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
        "metadata": {"component": app, "properties": [
            {"name": "oblique:dependency-notices-sha256",
             "value": digest(destination / "DEPENDENCY_NOTICES.txt")},
        ]},
        "components": list(components.values()),
        "dependencies": dependencies,
    })
    missing = sum("properties" in p for p in components.values())
    print(f"Inventoried {len(components)} dependencies. {missing} require further notice review.")
